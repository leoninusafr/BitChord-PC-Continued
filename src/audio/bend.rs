//! A song's clock, and playing it a little faster or slower: what lets Automix put two
//! songs on the same beat, to the sample.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

/// What a playing song and the audio thread tell each other.
#[derive(Default)]
pub struct Wire {
    /// Where the song is, in seconds into it (f64 bits).
    at: AtomicU64,
    /// Where its fade-out is to start, in the same seconds (0: right away).
    cue: AtomicU64,
    /// The song has ended or been dropped: nothing waits for it any more.
    gone: AtomicBool,
}

impl Wire {
    pub fn starting(at: f64) -> Arc<Self> {
        let w = Self::default();
        w.set(at);
        Arc::new(w)
    }

    pub fn secs(&self) -> f64 {
        f64::from_bits(self.at.load(Ordering::Relaxed))
    }

    pub fn position(&self) -> Duration {
        Duration::from_secs_f64(self.secs().max(0.0))
    }

    fn set(&self, at: f64) {
        self.at.store(at.to_bits(), Ordering::Relaxed);
    }

    pub fn cue_at(&self, at: f64) {
        self.cue.store(at.to_bits(), Ordering::Relaxed);
    }

    /// Whether it has got to where its fade-out starts.
    pub fn cued(&self) -> bool {
        self.secs() >= f64::from_bits(self.cue.load(Ordering::Relaxed))
    }

    /// Whether it has got to `at`, or never will.
    pub fn reached(&self, at: f64) -> bool {
        self.gone.load(Ordering::Relaxed) || self.secs() >= at
    }
}

const MAX_CHANNELS: usize = 8;
type Frame = [f32; MAX_CHANNELS];

/// Plays `inner` at a speed of its own, then eases back to normal; at normal speed the
/// samples pass through untouched. Keeps the song's clock either way.
pub struct Bend<S> {
    inner: S,
    wire: Arc<Wire>,
    channels: usize,
    rate: f64,
    /// Frames read from the song.
    read: f64,
    channel: usize,
    /// Set while the speed is, or was, off normal.
    bent: Option<Bent>,
}

struct Bent {
    /// Frames around the place being played: between the second and the third.
    near: [Frame; 4],
    frac: f64,
    from: f64,
    /// Frames played, how many of them at `from`, and how many the way back takes.
    played: f64,
    hold: f64,
    ease: f64,
    out: Frame,
    /// Back at normal speed: these frames are still to be handed on.
    rest: Option<usize>,
    /// Frames past the song's end so far.
    over: usize,
}

impl<S: rodio::Source> Bend<S> {
    pub fn new(inner: S, wire: Arc<Wire>) -> Self {
        let (channels, rate) = (inner.channels().get() as usize, inner.sample_rate().get() as f64);
        let read = wire.secs() * rate;
        Self { inner, wire, channels, rate, read, channel: 0, bent: None }
    }

    /// Play at `speed` for `hold` seconds, then ease back to normal over `ease`.
    pub fn at_speed(mut self, speed: f32, hold: f32, ease: f32) -> Self {
        if (speed - 1.0).abs() > 1e-5 && self.channels <= MAX_CHANNELS {
            let mut b = Bent { near: Default::default(), frac: 0.0, from: speed as f64, played: 0.0, hold: hold as f64 * self.rate, ease: (ease as f64 * self.rate).max(1.0), out: Default::default(), rest: None, over: 0 };
            for i in 1..4 {
                b.near[i] = self.frame().unwrap_or_default();
            }
            self.bent = Some(b);
        }
        self
    }

    /// Leaves out the song's first `secs`.
    pub fn leave_out(&mut self, secs: f64) {
        for _ in 0..(secs * self.rate) as u64 * self.channels as u64 {
            if self.inner.next().is_none() {
                break;
            }
        }
        self.read += (secs * self.rate).floor();
        self.wire.set(self.read / self.rate);
    }

    fn frame(&mut self) -> Option<Frame> {
        let mut f = Frame::default();
        for s in f.iter_mut().take(self.channels) {
            *s = self.inner.next()?;
        }
        self.read += 1.0;
        Some(f)
    }

    /// The next frame of a bent song into `out`; false at its end.
    fn step(&mut self) -> bool {
        let Some(mut b) = self.bent.take() else { return false };
        if let Some(i) = b.rest {
            // The last ones read ahead; then the song itself again.
            b.out = b.near[i];
            b.rest = Some(i + 1);
            self.wire.set((self.read - (4 - i) as f64) / self.rate);
            self.bent = Some(b);
            return true;
        }
        let t = b.frac as f32;
        for c in 0..self.channels {
            let [p, q, r, s] = [b.near[0][c], b.near[1][c], b.near[2][c], b.near[3][c]];
            // Catmull-Rom.
            b.out[c] = q + 0.5 * t * (r - p + t * (2.0 * p - 5.0 * q + 4.0 * r - s + t * (3.0 * (q - r) + s - p)));
        }
        self.wire.set((self.read - 3.0 + b.frac) / self.rate);
        b.played += 1.0;
        let x = ((b.played - b.hold) / b.ease).clamp(0.0, 1.0);
        let mut speed = b.from + (1.0 - b.from) * x * x * (3.0 - 2.0 * x);
        if x >= 1.0 {
            // A hair off, until a frame falls exactly on one of the song's.
            speed = if b.from > 1.0 { 1.0002 } else { 0.9998 };
        }
        let before = b.frac;
        b.frac += speed;
        let mut on = true;
        while b.frac >= 1.0 {
            b.frac -= 1.0;
            b.near.rotate_left(1);
            b.near[3] = self.frame().unwrap_or_else(|| {
                b.over += 1;
                Frame::default()
            });
            on = b.over <= 2;
        }
        if x >= 1.0 {
            if b.frac - before > 0.5 {
                // Slipped back past a whole frame: the second is what was just played.
                b.rest = Some(2);
            } else if before - b.frac > 0.5 || b.frac < 0.0003 {
                b.rest = Some(1);
            }
        }
        self.bent = Some(b);
        on
    }
}

impl<S: rodio::Source> Iterator for Bend<S> {
    type Item = rodio::Sample;

    fn next(&mut self) -> Option<rodio::Sample> {
        if self.channel == 0 && self.bent.as_ref().is_some_and(|b| b.rest.is_some_and(|i| i > 3)) {
            self.bent = None;
        }
        let s = if self.bent.is_some() {
            if self.channel == 0 && !self.step() {
                return None;
            }
            self.bent.as_ref()?.out[self.channel]
        } else {
            let s = self.inner.next()?;
            if self.channel == 0 {
                self.wire.set(self.read / self.rate);
                self.read += 1.0;
            }
            s
        };
        self.channel = (self.channel + 1) % self.channels;
        Some(s)
    }
}

impl<S: rodio::Source> rodio::Source for Bend<S> {
    fn current_span_len(&self) -> Option<usize> {
        if self.bent.is_some() { None } else { self.inner.current_span_len() }
    }
    fn channels(&self) -> rodio::ChannelCount {
        self.inner.channels()
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        self.inner.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
    fn try_seek(&mut self, pos: Duration) -> Result<(), rodio::source::SeekError> {
        self.inner.try_seek(pos)?;
        self.bent = None;
        self.channel = 0;
        self.read = pos.as_secs_f64() * self.rate;
        self.wire.set(pos.as_secs_f64());
        Ok(())
    }
}

impl<S> Drop for Bend<S> {
    fn drop(&mut self) {
        self.wire.gone.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZero;

    fn tone(frames: usize) -> rodio::buffer::SamplesBuffer {
        let x = (0..frames).flat_map(|i| { let s = (i as f32 * 0.05).sin(); [s, -s] }).collect::<Vec<_>>();
        rodio::buffer::SamplesBuffer::new(NonZero::new(2).unwrap(), NonZero::new(1000).unwrap(), x)
    }

    #[test]
    fn normal_speed_changes_nothing() {
        let wire = Wire::starting(0.0);
        let bend = Bend::new(tone(500), wire.clone());
        assert!(bend.eq(tone(500)));
        assert!((wire.secs() - 0.499).abs() < 1e-9);
        assert!(wire.reached(99.0));
    }

    #[test]
    fn a_bent_song_keeps_its_clock_and_lands_back_on_itself() {
        for speed in [0.95, 1.05] {
            let wire = Wire::starting(0.0);
            let mut bend = Bend::new(tone(30_000), wire.clone()).at_speed(speed, 2.0, 1.0);
            let mut heard = Vec::new();
            for i in 0..2000 {
                heard.push(bend.next().unwrap());
                assert_eq!(bend.next().unwrap(), -heard[i]);
                // What's heard is the song at the place the clock says.
                assert!((heard[i] - (wire.secs() as f32 * 1000.0 * 0.05).sin()).abs() < 0.002, "{speed} {i}");
            }
            assert!((wire.secs() - 1.999 * speed as f64).abs() < 0.002, "{}", wire.secs());
            // Past the way back it's the song's own samples again, none lost or doubled.
            let mut last = wire.secs();
            while bend.bent.is_some() {
                let s = bend.next().unwrap();
                bend.next();
                assert!((s - (wire.secs() as f32 * 1000.0 * 0.05).sin()).abs() < 0.003);
                assert!((wire.secs() - last - 0.001).abs() < 0.0001, "{} after {last}", wire.secs());
                last = wire.secs();
                assert!(last < 25.0);
            }
            let n = bend.count() / 2;
            assert!((last + n as f64 / 1000.0 - 29.999).abs() < 0.0011, "{last} {n}");
        }
    }
}