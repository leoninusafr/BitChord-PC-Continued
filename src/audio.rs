//! Audio engine: one thread owns the output device and a rodio `Player`.
//!
//! The UI talks to it through `AudioHandle`; status flows back through `AudioStatus`
//! (lock-free reads for the progress bar) plus a `Finished` event for auto-advance.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use rodio::cpal::traits::{DeviceTrait, HostTrait};
use rodio::mixer::{Mixer, MixerSource};
use rodio::{DeviceSinkBuilder, MixerDeviceSink, Player};

use crate::stream::{self, Shared};

pub use crate::stream::TrackDecoder;

#[path = "audio/bend.rs"]
mod bend;
use bend::{Bend, Wire};
#[path = "audio/eq.rs"]
pub mod eq;
#[path = "audio/limiter.rs"]
pub mod limiter;

pub enum AudioCmd {
    /// A decoder is ready for playback generation `generation`; stale generations are dropped.
    /// A decoder started mid-song (`at` > 0) is the seekable kind.
    Start { generation: u64, decoder: TrackDecoder, shared: Arc<Shared>, at: Duration },
    /// A decoder positioned at `at`, replacing the current one; only the latest seek's lands.
    Replace { generation: u64, seek: u64, decoder: TrackDecoder, at: Duration, seekable: bool },
    Pause,
    Resume,
    Stop,
    /// Another song is on its way: with crossfade on, fade this one out instead of
    /// stopping it, and fade the next one in when it starts.
    Handoff,
    Seek(Duration),
    /// Seek to where `pos` will have moved on to by the time the seek lands (`pos` was
    /// current at `at`): following someone else's playback (listen together).
    SeekLive { pos: Duration, at: std::time::Instant },
    Volume(f32),
    /// The output device failed (unplugged, headphones disconnected): sent by the
    /// device's error callback so the audio thread reopens one.
    DeviceLost,
    /// Play through this device (cpal's id) whenever it's connected; None follows the
    /// system default.
    SetDevice(Option<String>),
}

pub enum AudioEvent {
    Finished { generation: u64 },
    /// Close enough to the end that the next song should start, to crossfade into it.
    Ending { generation: u64 },
    /// The song's download failed, so playback stopped at `at` (or a seek to `at`
    /// couldn't be served). Reopening the song there resolves a fresh stream.
    Interrupted { generation: u64, at: Duration, reason: String },
    Error(String),
}

static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);

fn now_ms() -> u64 {
    EPOCH.elapsed().as_millis() as u64
}

#[derive(Default)]
pub struct AudioStatus {
    pub position_ms: AtomicU64,
    /// When `position_ms` was sampled (ms since EPOCH), for smooth extrapolation.
    sampled_at: AtomicU64,
    pub duration_ms: AtomicU64,
    pub playing: AtomicBool,
    /// Generation the UI most recently asked for; the engine ignores older decoders.
    pub wanted_gen: AtomicU64,
    /// f32 bits
    volume: AtomicU32,
    /// Turn loud tracks down and quiet tracks up to -14 LUFS target, with limiter.
    pub normalize: AtomicBool,
    /// Peak limiter active when normalization raises quiet songs.
    limit: Arc<AtomicBool>,
    /// The volume slider follows loudness (cubic) rather than amplitude.
    log_volume: AtomicBool,
    /// Smoothed output loudness 0..1 (f32 bits), for audio-reactive visuals.
    level: AtomicU32,
    /// Kicks heard so far (upper bits), and how hard the last was (lowest 8), for visuals.
    kick: AtomicU32,
    /// How far the output device runs behind the position (its buffer), in ms.
    latency_ms: AtomicU32,
    /// Crossfade length in ms; 0 = off.
    crossfade_ms: AtomicU32,
    /// 10-band equalizer parameters.
    eq: Arc<eq::EqParams>,
    /// DJ-style handoff rather than a straight-line crossfade (see `Ramp`).
    automix: AtomicBool,
    /// Tempo estimate of the playing song in BPM (f32 bits); 0 until one is heard.
    bpm: AtomicU32,
    mix_generation: AtomicU64,
    mix_duration_ms: AtomicU32,
    /// Where in the next song the mix brought it in.
    mix_entry_ms: AtomicU32,
    /// The song fetched to play next, for planning the mix into it.
    next: std::sync::Mutex<Option<Arc<Shared>>>,
    /// Where in the playing song that mix is to start (0: no plan).
    plan_ms: AtomicU32,
    /// How long two songs that don't go together on the beat are heard at once (0: unknown).
    blend_ms: AtomicU32,
    mix_active: AtomicBool,
    outgoing_position_ms: AtomicU64,
    outgoing_sampled_at: AtomicU64,
    outgoing_playing: AtomicBool,
    pp_paused: AtomicBool,
    /// Vocal suppression level 0..=1 (f32 bits).
    karaoke: Arc<AtomicU32>,
}

impl AudioStatus {
    pub fn bpm(&self) -> f32 {
        f32::from_bits(self.bpm.load(Ordering::Relaxed))
    }
    pub fn position(&self) -> Duration {
        Duration::from_millis(self.position_ms.load(Ordering::Relaxed))
    }

    /// Position extrapolated to now while playing, so progress moves smoothly between
    /// the engine's 100 ms updates.
    pub fn position_smooth(&self) -> Duration {
        let pos = self.position_ms.load(Ordering::Relaxed);
        if !self.playing.load(Ordering::Relaxed) {
            return Duration::from_millis(pos);
        }
        let age = now_ms().saturating_sub(self.sampled_at.load(Ordering::Relaxed)).min(250);
        Duration::from_millis(pos + age)
    }

    pub fn outgoing_position(&self) -> Duration {
        let pos = self.outgoing_position_ms.load(Ordering::Relaxed);
        let age = if self.outgoing_playing() { now_ms().saturating_sub(self.outgoing_sampled_at.load(Ordering::Relaxed)).min(250) } else { 0 };
        Duration::from_millis(pos + age)
    }

    pub fn outgoing_playing(&self) -> bool {
        self.outgoing_playing.load(Ordering::Relaxed)
    }

    fn sample_outgoing(&self, pos: Duration, playing: bool) {
        self.outgoing_position_ms.store(pos.as_millis() as u64, Ordering::Relaxed);
        self.outgoing_sampled_at.store(now_ms(), Ordering::Relaxed);
        self.outgoing_playing.store(playing, Ordering::Relaxed);
    }

    pub fn duration(&self) -> Option<Duration> {
        let d = self.duration_ms.load(Ordering::Relaxed);
        (d > 0).then(|| Duration::from_millis(d))
    }

    /// Automix's handoff window for a song of this length, in seconds: how much of the
    /// end is given to the next song coming in. 0 when Automix is off.
    pub fn mix_secs(&self, length: Option<Duration>) -> f32 {
        if !self.automix.load(Ordering::Relaxed) {
            return 0.0;
        }
        let plan = self.plan_ms.load(Ordering::Relaxed);
        if plan > 0 && let Some(d) = length {
            return (d.as_secs_f32() - plan as f32 / 1000.0).max(0.0);
        }
        mix_ms(self, length) as f32 / 1000.0
    }

    /// The song to play next is on its way: Automix listens to it ahead of time.
    pub fn set_next(&self, shared: &Arc<Shared>) {
        if self.automix.load(Ordering::Relaxed) {
            crate::beats::study(shared.clone());
        }
        *self.next.lock().unwrap() = Some(shared.clone());
    }

    /// Where in the song the mix brought it in, in seconds.
    pub fn mix_entry(&self) -> f32 {
        self.mix_entry_ms.load(Ordering::Relaxed) as f32 / 1000.0
    }

    pub fn mix_duration(&self, generation: u64) -> Option<f32> {
        (self.mix_generation.load(Ordering::Acquire) == generation)
            .then(|| self.mix_duration_ms.load(Ordering::Relaxed) as f32 / 1000.0)
    }

    pub fn mixing(&self) -> bool {
        self.mix_active.load(Ordering::Relaxed)
    }

    pub fn latency(&self) -> Duration {
        Duration::from_millis(self.latency_ms.load(Ordering::Relaxed) as u64)
    }

    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    /// How many kicks there have been, and how hard the last one was (0 to 1).
    pub fn kick(&self) -> (u32, f32) {
        let k = self.kick.load(Ordering::Relaxed);
        (k >> 8, (k & 255) as f32 / 255.0)
    }

    fn set_position(&self, ms: u64) {
        self.position_ms.store(ms, Ordering::Relaxed);
        self.sampled_at.store(now_ms(), Ordering::Relaxed);
    }
}

/// Sample-counted envelopes; Automix exchanges the lead at 65% of the blend.
#[derive(Clone, Copy)]
enum Ramp {
    In { at: u32, len: u32 },
    /// Down from `from` (a fade-in may have been cut short) to silence, then the source ends.
    Out { from: f32, at: u32, len: u32 },
    MixIn { at: u32, len: u32 },
    /// Same `from` as `Out`: the song may still be easing in when it's mixed out.
    MixOut { from: f32, at: u32, len: u32 },
    /// On the beat: both play in full around the middle, where the bass changes over.
    BeatIn { at: u32, len: u32 },
    BeatOut { from: f32, at: u32, len: u32 },
}

/// A smoothstep from 0 to 1, slow at both ends.
fn smoothstep(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

impl Ramp {
    fn gain(self) -> f32 {
        match self {
            Ramp::In { at, len } => at as f32 / len as f32,
            Ramp::Out { from, at, len } => from * (1.0 - at as f32 / len as f32),
            Ramp::MixIn { at, len } => mix_handoff(at as f32 / len as f32),
            Ramp::MixOut { from, at, len } => from * (1.0 - mix_handoff(at as f32 / len as f32)),
            Ramp::BeatIn { at, len } => beat_gain(at as f32 / len as f32),
            Ramp::BeatOut { from, at, len } => from * beat_gain(1.0 - at as f32 / len as f32),
        }
    }
}

/// How far through an Automix handoff the songs are: nothing for its first 30% (the
/// outgoing song keeps the floor), then a smooth swap over the rest.
fn mix_handoff(x: f32) -> f32 {
    smoothstep((x - 0.3) / 0.7)
}

/// The next song's level through a mix on the beat (the outgoing one's is its mirror): up
/// by the middle, a little under full while two play at once.
fn beat_gain(x: f32) -> f32 {
    smoothstep(x / 0.5) * (1.0 - 0.2 * (std::f32::consts::PI * x.clamp(0.0, 1.0)).sin())
}

/// How far the bass has gone over to the next song: a quick swap in the middle, as two
/// bass lines at once are mud.
fn bass_swap(x: f32) -> f32 {
    smoothstep((x - 0.47) / 0.06)
}

/// How far a song's singing is held back at this point of a mix: the next one's until the
/// song before has stopped singing. Two people singing different words is what sounds wrong.
fn voice_held(ramp: Option<Ramp>) -> f32 {
    let x = |at: u32, len: u32| at as f32 / len as f32;
    match ramp {
        Some(Ramp::BeatOut { at, len, .. }) => smoothstep((x(at, len) - 0.36) / 0.2),
        Some(Ramp::BeatIn { at, len }) => 1.0 - smoothstep((x(at, len) - 0.44) / 0.2),
        // These change over later (see `mix_handoff`).
        Some(Ramp::MixOut { at, len, .. }) => smoothstep((x(at, len) - 0.42) / 0.2),
        Some(Ramp::MixIn { at, len }) => 1.0 - smoothstep((x(at, len) - 0.54) / 0.2),
        _ => 0.0,
    }
}

const AUTOMIX_FADE: u32 = 1 << 31;
const BEAT_FADE: u32 = 1 << 30;
const FX_MAX_FRAMES: usize = 48_000;

struct MixFx {
    ring: Vec<f32>,
    channels: usize,
    frame: usize,
    channel: usize,
    rate: f32,
    low: [f32; 8],
    body: [f32; 8],
    mid: [f32; 8],
    mid_k: f32,
    /// What both speakers have in common, below and up to the top of a voice.
    voice: [f32; 2],
    voice_k: [f32; 2],
    low_k: f32,
    body_k: f32,
    beat: f32,
    rhythmic: bool,
    bass: f32,
    treble: f32,
    wet: f32,
    flange: f32,
    tail: Option<(f32, bool)>,
    ticks: u64,
}

impl MixFx {
    fn new(rate: u32, channels: u16) -> Option<Self> {
        if channels > 8 {
            return None;
        }
        let frames = ((rate as usize * 3) / 4).clamp(2, FX_MAX_FRAMES);
        Some(Self {
            ring: vec![0.0; frames * channels as usize],
            channels: channels as usize,
            frame: 0,
            channel: 0,
            rate: rate as f32,
            low: [0.0; 8],
            body: [0.0; 8],
            mid: [0.0; 8],
            mid_k: 1.0 - (-std::f32::consts::TAU * 1500.0 / rate as f32).exp(),
            voice: [0.0; 2],
            voice_k: [200.0, 8000.0].map(|hz: f32| 1.0 - (-std::f32::consts::TAU * hz / rate as f32).exp()),
            low_k: 1.0 - (-std::f32::consts::TAU * 180.0 / rate as f32).exp(),
            body_k: 1.0 - (-std::f32::consts::TAU * 4000.0 / rate as f32).exp(),
            beat: 0.5 * rate as f32,
            rhythmic: false,
            bass: 1.0,
            treble: 1.0,
            wet: 0.0,
            flange: 0.0,
            tail: None,
            ticks: 0,
        })
    }

    fn begin(&mut self, bpm: f32) {
        self.rhythmic = (70.0..=180.0).contains(&bpm);
        self.beat = self.rate * if self.rhythmic { 60.0 / bpm } else { 0.5 };
        while self.beat > (self.ring.len() / self.channels - 1) as f32 {
            self.beat *= 0.5;
        }
        self.beat = self.beat.max(1.0);
        self.ticks = 0;
    }

    fn tap(&self, delay: f32) -> f32 {
        let frames = self.ring.len() / self.channels;
        let delay = delay.clamp(1.0, (frames - 1) as f32);
        let whole = delay as usize;
        let frac = delay - whole as f32;
        let a = (self.frame + frames - whole) % frames;
        let b = (a + frames - 1) % frames;
        self.ring[a * self.channels + self.channel] * (1.0 - frac) + self.ring[b * self.channels + self.channel] * frac
    }

    /// Take the singing out by `held` (0 to 1): it's mixed to the middle, where the rest of
    /// a song mostly isn't. The bass stays.
    fn hold_voice(&mut self, l: f32, r: f32, held: f32) -> (f32, f32) {
        let middle = 0.5 * (l + r);
        for (v, k) in self.voice.iter_mut().zip(self.voice_k) {
            *v += k * (middle - *v);
        }
        let out = 0.9 * held * (self.voice[1] - self.voice[0]);
        (l - out, r - out)
    }

    fn process(&mut self, input: f32, ramp: Option<Ramp>) -> f32 {
        let c = self.channel;
        self.low[c] += self.low_k * (input - self.low[c]);
        self.body[c] += self.body_k * (input - self.body[c]);
        let swap = match ramp {
            Some(Ramp::BeatIn { at, len }) => Some(1.0 - bass_swap(at as f32 / len as f32)),
            Some(Ramp::BeatOut { at, len, .. }) => Some(bass_swap(at as f32 / len as f32)),
            _ => None,
        };
        // Snares and hats of the one coming in stay back until the middle, and those of the one
        // going out leave after it: two sets at full level is what sounds crowded.
        self.mid[c] += self.mid_k * (input - self.mid[c]);
        let bright = match ramp {
            Some(Ramp::BeatIn { at, len }) => 1.0 - smoothstep((at as f32 / len as f32 - 0.2) / 0.3),
            Some(Ramp::BeatOut { at, len, .. }) => smoothstep((at as f32 / len as f32 - 0.5) / 0.3),
            _ => 0.0,
        };
        let input = swap.map_or(input, |s| input - 0.9 * s * self.low[c] - 0.7 * bright * (input - self.mid[c]));
        let blend = match ramp {
            Some(Ramp::MixIn { at, len }) => Some((at as f32 / len as f32, false)),
            Some(Ramp::MixOut { at, len, .. }) => Some((at as f32 / len as f32, true)),
            Some(Ramp::Out { .. }) => self.tail,
            _ => None,
        };
        self.tail = blend;
        let mut result = input;
        let mut history = input;
        if let Some((x, outgoing)) = blend {
            if c == 0 && self.ticks % 32 == 0 {
                let handoff = mix_handoff(x);
                self.bass = if outgoing { 1.0 - 0.85 * smoothstep((x - 0.35) / 0.3) } else { 0.15 + 0.85 * smoothstep((x - 0.58) / 0.25) };
                self.treble = if outgoing { 1.0 - 0.5 * handoff } else { 0.7 + 0.3 * handoff };
                self.wet = if outgoing { 0.4 * smoothstep((x - 0.3) / 0.35) } else { 0.0 };
                // The comb sweeps over two beats, fast enough to hear as a flanger.
                let phase = self.ticks as f32 / (self.beat * 2.0) * std::f32::consts::TAU;
                self.flange = self.rate * (0.0006 + 0.0026 * (0.5 + 0.5 * phase.sin()));
            }
            result = input + (self.bass - 1.0) * self.low[c] + (self.treble - 1.0) * (input - self.body[c]);
            if outgoing {
                // Dry plus its own delayed copy: the swept comb is the flanger.
                let flanged = 0.5 * (input + self.tap(self.flange));
                let tail = if self.rhythmic {
                    // A half-beat repeat stutters the last bar under the flanged comb.
                    0.45 * self.tap(self.beat * 0.5) + 0.55 * flanged
                } else {
                    let reverb = (self.tap(self.rate * 0.071) + self.tap(self.rate * 0.113) + self.tap(self.rate * 0.173)) / 3.0;
                    0.4 * reverb + 0.6 * flanged
                };
                history = input * 0.7 + tail * 0.3;
                result = result * (1.0 - self.wet) + tail * self.wet;
            }
        }
        self.ring[self.frame * self.channels + c] = history;
        self.channel += 1;
        if self.channel == self.channels {
            self.channel = 0;
            self.frame = (self.frame + 1) % (self.ring.len() / self.channels);
            self.ticks += 1;
        }
        result
    }

    fn reset(&mut self) {
        self.ring.fill(0.0);
        self.low.fill(0.0);
        self.body.fill(0.0);
        self.mid.fill(0.0);
        self.voice.fill(0.0);
        self.frame = 0;
        self.channel = 0;
        self.tail = None;
        self.ticks = 0;
    }
}

/// Pass-through source that tracks loudness (RMS over ~23 ms windows, smoothed) and
/// applies crossfade ramps. `fade_out` is set by the audio thread to the fade-out
/// length in ms (0 = keep playing); a new value restarts it from the current gain.
struct Meter<S> {
    kicks: Kicks,
    inner: S,
    status: Arc<AudioStatus>,
    fade_out: Arc<AtomicU32>,
    seen_out: u32,
    ramp: Option<Ramp>,
    /// Automix's handoff curves rather than the straight-line fade.
    mix: bool,
    acc: f32,
    n: u32,
    smooth: f32,
    tempo: Tempo,
    analysis: Arc<OnceLock<Option<f32>>>,
    analysis_acc: f32,
    fx: Option<MixFx>,
    /// The right speaker's half of a frame whose left one has gone out.
    right: Option<f32>,
    pp_pos: f32,
    pp_step_down: f32,
    pp_step_up: f32,
    /// Its fade-out may be cued for a place in the song.
    wire: Option<Arc<Wire>>,
    /// Silent until that song has got to that place, to come in right on its beat.
    wait: Option<(Arc<Wire>, f64)>,
    channel: u16,
}

/// Listens for the kick drum: where the lowest notes suddenly get louder than they've been.
struct Kicks {
    k: f32,
    low: [f32; 2],
    acc: f32,
    /// How loud they usually are, and how many readings ago the last kick was.
    usual: f32,
    since: u32,
}

impl Kicks {
    /// `per_sec`: samples a second, over all channels.
    fn new(per_sec: f32) -> Self {
        Self { k: 1.0 - (-std::f32::consts::TAU * 110.0 / per_sec).exp(), low: [0.0; 2], acc: 0.0, usual: 0.0, since: 0 }
    }

    fn push(&mut self, s: f32) {
        self.low[0] += self.k * (s - self.low[0]);
        self.low[1] += self.k * (self.low[0] - self.low[1]);
        self.acc += self.low[1] * self.low[1];
    }

    /// Every 2048 samples: how hard a kick there was, if there was one.
    fn read(&mut self) -> Option<f32> {
        let e = (self.acc / 2048.0).sqrt();
        self.acc = 0.0;
        self.since += 1;
        let over = e / self.usual.max(0.004);
        self.usual += (e - self.usual) * 0.05;
        // A quarter of a second apart at least.
        if over < 1.45 || e < 0.012 || self.since < 10 {
            return None;
        }
        self.since = 0;
        Some((0.4 + (over - 1.45) * 0.6).min(1.0))
    }
}

/// Rough tempo tracking for Automix's phrase length: the spacing that repeats most in
/// the music's loudness impulses over the last few seconds.
struct Tempo {
    prev: f32,
    hist: [f32; 300],
    count: usize,
    /// The song's tempo is settled; nothing more to analyse in it.
    done: bool,
    /// How many ms one loudness reading covers.
    hop_ms: f32,
}

impl Tempo {
    fn new(hop_ms: f32) -> Self {
        Self { prev: 0.0, hist: [0.0; 300], count: 0, done: false, hop_ms }
    }

    // One bounded analysis pass, including when no reliable beat is found.
    fn push(&mut self, e: f32) -> Option<f32> {
        if self.done {
            return None;
        }
        let flux = (e - self.prev).max(0.0);
        self.prev = e;
        self.hist[self.count] = flux;
        self.count += 1;
        if self.count < self.hist.len() {
            return None;
        }
        self.done = true;
        self.estimate()
    }

    fn estimate(&self) -> Option<f32> {
        let n = self.hist.len();
        let mean = self.hist.iter().sum::<f32>() / n as f32;
        let power = self.hist.iter().map(|e| (e - mean).powi(2)).sum::<f32>() / n as f32;
        if power <= 1e-12 {
            return None;
        }
        // Beats of 0.30–1.20 s, with the middle of that range preferred so half- and
        // double-time patterns land on the tempo people would tap.
        let lo = ((0.30 * 1000.0 / self.hop_ms) as usize).max(4);
        let hi = ((1.20 * 1000.0 / self.hop_ms) as usize).min(n / 2);
        let mut best = (0.0f32, 0usize);
        for lag in lo..=hi {
            let c: f32 = (lag..n).map(|i| (self.hist[i] - mean) * (self.hist[i - lag] - mean)).sum::<f32>() / (n - lag) as f32;
            let secs = lag as f32 * self.hop_ms / 1000.0;
            let prior = (-(secs / 0.5).ln().powi(2) / (2.0 * 0.4 * 0.4)).exp();
            let score = c / power * prior;
            if score > best.0 {
                best = (score, lag);
            }
        }
        if best.0 < 0.08 {
            return None;
        }
        let mut bpm = 60_000.0 / (best.1 as f32 * self.hop_ms);
        while bpm < 70.0 {
            bpm *= 2.0;
        }
        while bpm > 180.0 {
            bpm /= 2.0;
        }
        Some(bpm)
    }
}

impl<S: rodio::Source> Meter<S> {
    fn new(inner: S, status: Arc<AudioStatus>, fade_in_ms: u32, fade_out: Arc<AtomicU32>, mix: bool, analysis: Arc<OnceLock<Option<f32>>>) -> Self {
        let hop_ms = 2048.0 / (inner.sample_rate().get() as f32 * inner.channels().get() as f32) * 1000.0;
        let mut tempo = Tempo::new(hop_ms);
        tempo.done = analysis.get().is_some();
        let mut fx = if status.automix.load(Ordering::Relaxed) { MixFx::new(inner.sample_rate().get(), inner.channels().get()) } else { None };
        if let Some(fx) = &mut fx {
            fx.begin(analysis.get().copied().flatten().unwrap_or(0.0));
        }
        let per_sec = (inner.sample_rate().get() as f32 * inner.channels().get() as f32).max(1.0);
        let pp_pos = if status.pp_paused.load(Ordering::Relaxed) { 0.0 } else { 1.0 };
        let pp_step_down = 1.0 / (per_sec * 0.200);
        let pp_step_up = 1.0 / (per_sec * 0.160);
        let mut m = Self {
            kicks: Kicks::new(per_sec),
            inner,
            status,
            fade_out,
            seen_out: 0,
            ramp: None,
            mix,
            acc: 0.0,
            n: 0,
            smooth: 0.0,
            tempo,
            analysis,
            analysis_acc: 0.0,
            fx,
            right: None,
            pp_pos,
            pp_step_down,
            pp_step_up,
            wire: None,
            wait: None,
            channel: 0,
        };
        if fade_in_ms > 0 {
            m.ramp = Some(if mix { Ramp::MixIn { at: 0, len: m.samples(fade_in_ms) } } else { Ramp::In { at: 0, len: m.samples(fade_in_ms) } });
        }
        m
    }

    fn wired(mut self, wire: Arc<Wire>) -> Self {
        self.wire = Some(wire);
        self
    }

    /// Come in over `out` when it gets to `at`, over `len_ms`.
    fn on_beat(mut self, out: Arc<Wire>, at: f64, len_ms: u32) -> Self {
        self.wait = Some((out, at));
        self.ramp = Some(Ramp::BeatIn { at: 0, len: self.samples(len_ms) });
        self
    }

    fn samples(&self, ms: u32) -> u32 {
        let per_sec = self.inner.sample_rate().get() as u64 * self.inner.channels().get() as u64;
        (per_sec * ms as u64 / 1000).max(1) as u32
    }
}

impl<S: rodio::Source> Iterator for Meter<S> {
    type Item = rodio::Sample;
    fn next(&mut self) -> Option<Self::Item> {
        if let Some((out, at)) = &self.wait {
            if self.channel == 0 && out.reached(*at) {
                self.wait = None;
            } else {
                self.channel = (self.channel + 1) % self.inner.channels().get();
                return Some(0.0);
            }
        }
        let out = self.fade_out.load(Ordering::Relaxed);
        if out != self.seen_out && (out & BEAT_FADE == 0 || self.wire.as_ref().is_none_or(|w| w.cued())) {
            self.seen_out = out;
            let from = self.ramp.map_or(1.0, Ramp::gain);
            let len = self.samples(out & !(AUTOMIX_FADE | BEAT_FADE));
            self.mix = out & AUTOMIX_FADE != 0;
            if self.mix && let Some(fx) = &mut self.fx {
                fx.begin(self.analysis.get().copied().flatten().unwrap_or(0.0));
            }
            self.ramp = Some(if out & BEAT_FADE != 0 { Ramp::BeatOut { from, at: 0, len } } else if self.mix { Ramp::MixOut { from, at: 0, len } } else { Ramp::Out { from, at: 0, len } });
        }
        if let Some(Ramp::Out { at, len, .. } | Ramp::MixOut { at, len, .. } | Ramp::BeatOut { at, len, .. }) = self.ramp
            && at >= len
        {
            return None;
        }
        let mut s = match self.right.take() {
            Some(r) => r,
            None => {
                let l = self.inner.next()?;
                match &mut self.fx {
                    Some(fx) if fx.channels == 2 && fx.channel == 0 && matches!(self.ramp, Some(Ramp::MixIn { .. } | Ramp::MixOut { .. } | Ramp::BeatIn { .. } | Ramp::BeatOut { .. })) => {
                        let (l, r) = fx.hold_voice(l, self.inner.next()?, voice_held(self.ramp));
                        self.right = Some(r);
                        l
                    }
                    _ => l,
                }
            }
        };
        if !self.tempo.done {
            self.analysis_acc += s * s;
        }
        if let Some(fx) = &mut self.fx {
            s = fx.process(s, self.ramp);
        }
        if let Some(ramp) = &mut self.ramp {
            s *= ramp.gain();
            match ramp {
                Ramp::In { at, len } | Ramp::MixIn { at, len } | Ramp::BeatIn { at, len } => {
                    *at += 1;
                    if *at >= *len {
                        self.ramp = None;
                    }
                }
                Ramp::Out { at, .. } | Ramp::MixOut { at, .. } | Ramp::BeatOut { at, .. } => *at += 1,
            }
        }
        if self.status.pp_paused.load(Ordering::Relaxed) {
            self.pp_pos = (self.pp_pos - self.pp_step_down).max(0.0);
        } else if self.pp_pos < 1.0 {
            self.pp_pos = (self.pp_pos + self.pp_step_up).min(1.0);
        }
        if self.pp_pos < 1.0 {
            let ease = 0.5 - 0.5 * (self.pp_pos * std::f32::consts::PI).cos();
            s *= ease * ease;
        }
        self.acc += s * s;
        self.kicks.push(s);
        self.n += 1;
        if self.n == 2048 {
            let rms = (self.acc / 2048.0).sqrt();
            // Fast attack, slow release, like a VU meter.
            let k = if rms > self.smooth { 0.6 } else { 0.08 };
            self.smooth += (rms - self.smooth) * k;
            let kick = self.kicks.read();
            // A song fading out is no longer the one the visuals follow.
            if self.seen_out == 0 {
                if let Some(hard) = kick {
                    let count = (self.status.kick.load(Ordering::Relaxed) >> 8).wrapping_add(1);
                    self.status.kick.store((count << 8) | (hard * 255.0) as u32, Ordering::Relaxed);
                }
                self.status.level.store(self.smooth.min(1.0).to_bits(), Ordering::Relaxed);
                if self.status.automix.load(Ordering::Relaxed) && !self.tempo.done {
                    let bpm = self.tempo.push((self.analysis_acc / 2048.0).sqrt());
                    if self.tempo.done {
                        let _ = self.analysis.set(bpm);
                        self.status.bpm.store(bpm.unwrap_or(0.0).to_bits(), Ordering::Relaxed);
                        log::debug!("audio: tempo analysis complete: {bpm:?}");
                    }
                }
            }
            self.acc = 0.0;
            self.analysis_acc = 0.0;
            self.n = 0;
        }
        Some(s)
    }
}

impl<S: rodio::Source> rodio::Source for Meter<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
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
        self.ramp = None;
        self.wait = None;
        self.right = None;
        self.channel = 0;
        self.acc = 0.0;
        self.analysis_acc = 0.0;
        self.n = 0;
        if let Some(fx) = &mut self.fx {
            fx.reset();
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct AudioHandle {
    tx: Sender<AudioCmd>,
    pub status: Arc<AudioStatus>,
}

impl AudioHandle {
    pub fn send(&self, cmd: AudioCmd) {
        let _ = self.tx.send(cmd);
    }

    pub fn volume(&self) -> f32 {
        f32::from_bits(self.status.volume.load(Ordering::Relaxed))
    }

    pub fn set_normalize(&self, on: bool) {
        self.status.normalize.store(on, Ordering::Relaxed);
        self.status.limit.store(on, Ordering::Relaxed);
        self.send(AudioCmd::Volume(self.volume()));
    }

    /// Takes effect at once, gliding smoothly without clicks.
    pub fn set_eq(&self, on: bool, gains: &eq::Gains, no_clip: bool) {
        self.status.eq.set(on, gains, no_clip);
    }

    /// Switches the slider's curve, moving it so the music stays as loud as it was.
    pub fn set_log_volume(&self, on: bool) {
        if self.status.log_volume.swap(on, Ordering::Relaxed) != on {
            let v = self.volume();
            self.status.volume.store(if on { v.cbrt() } else { v.powi(3) }.to_bits(), Ordering::Relaxed);
        }
        self.send(AudioCmd::Volume(self.volume()));
    }

    pub fn set_crossfade(&self, secs: u32) {
        self.status.crossfade_ms.store(secs * 1000, Ordering::Relaxed);
    }

    /// Automix's handoff shape for the crossfade (see `Ramp::MixIn`).
    pub fn set_automix(&self, on: bool) {
        self.status.automix.store(on, Ordering::Relaxed);
    }

    pub fn set_karaoke(&self, level: f32) {
        self.status.karaoke.store(level.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn set_volume(&self, v: f32) {
        self.status.volume.store(v.to_bits(), Ordering::Relaxed);
        self.send(AudioCmd::Volume(v));
    }
}

/// Volume normalization the way YouTube Music does it: tracks mastered louder than
/// the -14 LUFS target are turned down by the difference; quieter ones are left alone
/// (boosting would clip).
/// A seek that needs a new decoder built over the stream buffer (off the audio thread).
struct SeekJob {
    shared: Arc<Shared>,
    pos: Duration,
    /// For a live seek (a jam): the host position and when it was, to catch up after the build.
    live: Option<(Duration, std::time::Instant)>,
    generation: u64,
    seek: u64,
}

/// Build a decoder for `j` (it may wait for the download) and hand it to the audio thread.
fn build_seek(j: SeekJob, tx: &Sender<AudioCmd>, events: &Sender<AudioEvent>) {
    let SeekJob { shared, pos, live, generation, seek } = j;
    let seekable = !pos.is_zero();
    let res = stream::decoder(shared.clone(), seekable).map_err(|e| e.to_string()).and_then(|mut d| {
        // Building it may have waited for the download: catch up.
        let pos = live.map_or(pos, |(p, at)| p + at.elapsed());
        if seekable {
            rodio::Source::try_seek(&mut d, pos).map_err(|e| e.to_string())?;
        }
        Ok((d, pos))
    });
    match res {
        Ok((decoder, pos)) => {
            let _ = tx.send(AudioCmd::Replace { generation, seek, decoder, at: pos, seekable });
        }
        Err(e) => match shared.error() {
            Some(reason) => {
                let _ = events.send(AudioEvent::Interrupted { generation, at: pos, reason });
            }
            None => {
                let _ = events.send(AudioEvent::Error(format!("Seek failed: {e}")));
            }
        },
    }
}

/// A song fading out under the next one, kept until it's silent.
struct Fading {
    player: Player,
    wire: Arc<Wire>,
    shared: Option<Arc<Shared>>,
    out: Arc<AtomicU32>,
    /// Still at full volume, waiting for the next song to start (as Morphe does): when
    /// that was asked for, and how much of this song was left then.
    waiting: Option<(Instant, Option<Duration>)>,
    /// The song ended on its own rather than being skipped: this handoff gets the whole
    /// musical phrase.
    natural: bool,
}

impl Fading {
    /// Start the fade-out, over what's left of the song if that's shorter. Returns its length.
    fn start(&mut self, crossfade: u32, automix: bool) -> u32 {
        let left = self.waiting.take().and_then(|(at, left)| Some(left?.saturating_sub(at.elapsed())));
        let len = crossfade.min(left.map_or(u32::MAX, |l| l.as_millis() as u32)).max(QUICK_FADE_MS);
        self.out.store(len | if automix { AUTOMIX_FADE } else { 0 }, Ordering::Relaxed);
        len
    }
}

impl Drop for Fading {
    fn drop(&mut self) {
        if let Some(s) = &self.shared {
            s.cancel();
        }
    }
}

/// Fade-outs shorter than this would click: a crossfade cut short by another skip, or
/// one too close to the end of the song.
const QUICK_FADE_MS: u32 = 40;

/// How long a song keeps playing at full volume for the next one to load before it
/// fades out anyway.
const HANDOFF_WAIT: Duration = Duration::from_secs(3);

/// Automix counts its mix in bars of four beats: eight bars normally, sixteen on a song
/// long enough to hold them, and never more than 32 — nor longer than this, or than a
/// third of the song.
const AUTOMIX_BARS: f32 = 8.0;
const AUTOMIX_BARS_LONG: f32 = 16.0;
const AUTOMIX_MAX_BARS: f32 = 32.0;
const AUTOMIX_MAX_MS: u32 = 12_000;
const AUTOMIX_MIN_MS: u32 = 4_000;

/// How long the mix runs, in ms. Automix works it out from the bars and the tempo it
/// hears in the outgoing song; a plain crossfade uses its setting.
fn mix_ms(status: &AudioStatus, length: Option<Duration>) -> u32 {
    let crossfade = status.crossfade_ms.load(Ordering::Relaxed);
    if !status.automix.load(Ordering::Relaxed) {
        return crossfade;
    }
    let blend = status.blend_ms.load(Ordering::Relaxed);
    if blend > 0 {
        return blend;
    }
    let bpm = f32::from_bits(status.bpm.load(Ordering::Relaxed));
    if !(40.0..=240.0).contains(&bpm) {
        // Nothing to count bars with yet: the crossfade length stands in.
        return crossfade;
    }
    let bars = if length.is_some_and(|d| d >= Duration::from_secs(240)) { AUTOMIX_BARS_LONG } else { AUTOMIX_BARS };
    let ms = (bars.min(AUTOMIX_MAX_BARS) * 4.0 * 60_000.0 / bpm) as u32;
    let ms = ms.clamp(AUTOMIX_MIN_MS, AUTOMIX_MAX_MS);
    // A short song saves room for its own mix: a third of it at most.
    length.map_or(ms, |d| ms.min((d.as_millis() as u32 / 3).max(QUICK_FADE_MS)))
}

/// How much of the song's end goes to the mix, in seconds.
fn mix_window(status: &AudioStatus, length: Option<Duration>) -> f32 {
    if status.automix.load(Ordering::Relaxed) { status.mix_secs(length) } else { mix_ms(status, length) as f32 / 1000.0 }
}

/// Gain for a volume slider position. Ears hear amplitude roughly logarithmically,
/// so on a linear slider nearly all the change is in its bottom few pixels; the cubic
/// curve (PulseAudio's) spreads it out: half way is -18 dB.
fn slider_gain(status: &AudioStatus, v: f32) -> f32 {
    if status.log_volume.load(Ordering::Relaxed) { v.powi(3) } else { v }
}

fn norm_gain(status: &AudioStatus, shared: Option<&Shared>) -> f32 {
    if !status.normalize.load(Ordering::Relaxed) {
        return 1.0;
    }
    match shared.and_then(|s| s.loudness_db) {
        Some(db) if db.is_finite() => 10f32.powf((-db).clamp(-24.0, 9.0) / 20.0),
        _ => 1.0,
    }
}

/// The output device. Players play into a mixer of our own that the device pulls
/// from, so when the device goes away (Bluetooth headphones disconnecting) or the
/// default changes (them reconnecting), a new one carries on from the same samples
/// without touching the players or the songs in them.
struct Output {
    mixer: Mixer,
    /// Our mixer's output while no device has it; the device's `Bridge` holds it.
    slot: Arc<std::sync::Mutex<Option<MixerSource>>>,
    sink: Option<MixerDeviceSink>,
    /// The device in use (cpal's id), to notice the default changing.
    device: Option<String>,
    /// The device the user picked; the default stands in while it's not connected.
    preferred: Option<String>,
    /// Set by the device's error callback.
    lost: Arc<AtomicBool>,
    checked: Instant,
}

impl Output {
    fn new(tx: Sender<AudioCmd>, status: &AudioStatus, preferred: Option<String>) -> Self {
        // Mix at the device's own format, so the usual case needs no conversion.
        let config = target(preferred.as_deref()).and_then(|d| d.default_output_config().ok());
        let channels = config.as_ref().and_then(|c| std::num::NonZero::new(c.channels())).unwrap_or(std::num::NonZero::new(2).unwrap());
        let rate = config.as_ref().and_then(|c| std::num::NonZero::new(c.sample_rate())).unwrap_or(std::num::NonZero::new(48_000).unwrap());
        let (mixer, source) = rodio::mixer::mixer(channels, rate);
        let lost = Arc::new(AtomicBool::new(false));
        let mut out = Self { mixer, slot: Arc::new(std::sync::Mutex::new(Some(source))), sink: None, device: None, preferred, lost, checked: Instant::now() };
        out.open(tx, status);
        out
    }

    /// Opens the picked device, or the default one. False if there's none to open.
    fn open(&mut self, tx: Sender<AudioCmd>, status: &AudioStatus) -> bool {
        // The old device's stream gives our mixer back when it's dropped.
        self.sink = None;
        self.device = None;
        self.checked = Instant::now();
        let Some(device) = target(self.preferred.as_deref()) else {
            return false;
        };
        let id = device.id().map(|i| i.to_string()).ok();
        let lost = self.lost.clone();
        lost.store(false, Ordering::Relaxed);
        let on_error = move |e: rodio::cpal::StreamError| {
            log::warn!("audio: output device error: {e}");
            if !lost.swap(true, Ordering::Relaxed) {
                let _ = tx.send(AudioCmd::DeviceLost);
            }
        };
        let sink = match DeviceSinkBuilder::from_device(device).and_then(|b| b.with_error_callback(on_error).open_sink_or_fallback()) {
            Ok(s) => s,
            Err(e) => {
                log::warn!("audio: couldn't open the output device: {e}");
                return false;
            }
        };
        // A stream that failed on its own hands the mixer back as its thread exits,
        // which can be just after it reported the error.
        let waited = Instant::now();
        let source = loop {
            if let Some(source) = self.slot.lock().unwrap().take() {
                break source;
            }
            if waited.elapsed() > Duration::from_secs(1) {
                log::warn!("audio: mixer still held by the old device");
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let mut sink = sink;
        sink.log_on_drop(false);
        let channels = rodio::Source::channels(&source).get();
        let rate = rodio::Source::sample_rate(&source).get();
        let eq = eq::Eq::new(status.eq.clone(), rate, channels);
        let limiter = limiter::Limiter::new(status.limit.clone(), rate, channels);
        let lp_alpha = (2.0 * std::f32::consts::PI * 180.0 / (rate.max(1) as f32 + 2.0 * std::f32::consts::PI * 180.0)).clamp(0.001, 0.5);
        sink.mixer().add(Bridge {
            inner: Some(source),
            slot: self.slot.clone(),
            channels,
            n: 0,
            eq,
            limiter,
            karaoke: status.karaoke.clone(),
            lp_alpha,
            karaoke_lp: 0.0,
            karaoke_pending_r: None,
        });
        // The position counts samples handed to the device; it plays them a buffer later
        // (rodio asks for ~50 ms), plus the shared-mode device period (~10 ms) and limiter lookahead.
        let rate = sink.config().sample_rate().get().max(1);
        let buffer_ms = match sink.config().buffer_size() {
            rodio::cpal::BufferSize::Fixed(n) => *n as u64 * 1000 / rate as u64,
            rodio::cpal::BufferSize::Default => 0,
        };
        status.latency_ms.store((buffer_ms + 10) as u32 + limiter::LOOKAHEAD_MS, Ordering::Relaxed);
        log::info!("audio: output device {:?} at {} Hz", id, rate);
        self.sink = Some(sink);
        self.device = id;
        true
    }

    /// Whether the device to play through (the picked one if it's connected, else the
    /// default) differs from the one in use.
    fn default_changed(&mut self) -> bool {
        self.checked = Instant::now();
        let want = target(self.preferred.as_deref()).and_then(|d| d.id().ok()).map(|i| i.to_string());
        want.is_some() && want != self.device
    }
}

/// The picked device if it's connected, else the system default.
fn target(preferred: Option<&str>) -> Option<rodio::cpal::Device> {
    let host = rodio::cpal::default_host();
    if let Some(want) = preferred
        && let Some(d) = host.output_devices().ok().and_then(|mut all| all.find(|d| d.id().is_ok_and(|i| i.to_string() == want)))
    {
        return Some(d);
    }
    host.default_output_device()
}

/// An output device to offer in settings.
#[derive(Clone, PartialEq)]
pub struct OutputDevice {
    /// cpal's id: stable across reconnects.
    pub id: String,
    pub name: String,
}

/// The connected output devices, by the names Windows' sound settings show.
pub fn output_devices() -> Vec<OutputDevice> {
    let Ok(all) = rodio::cpal::default_host().output_devices() else { return Vec::new() };
    let mut out: Vec<OutputDevice> = all
        .filter_map(|d| {
            let id = d.id().ok()?.to_string();
            let desc = d.description().ok()?;
            // "Speakers (Realtek(R) Audio)" rather than just "Speakers".
            let name = desc.extended().first().cloned().unwrap_or_else(|| desc.name().to_owned());
            Some(OutputDevice { id, name })
        })
        .collect();
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

/// Our mixer's output, as a source in the device's mixer. Never ends, so the device
/// keeps it; gives the mixer back when the device's stream drops it.
struct Bridge {
    inner: Option<MixerSource>,
    slot: Arc<std::sync::Mutex<Option<MixerSource>>>,
    channels: u16,
    /// Samples handed out, to give the mixer back on a frame boundary (else the next
    /// device would get the channels swapped).
    n: u64,
    eq: eq::Eq,
    limiter: limiter::Limiter,
    karaoke: Arc<AtomicU32>,
    lp_alpha: f32,
    karaoke_lp: f32,
    karaoke_pending_r: Option<f32>,
}

impl Iterator for Bridge {
    type Item = rodio::Sample;
    fn next(&mut self) -> Option<Self::Item> {
        let channel = (self.n % self.channels.max(1) as u64) as usize;
        self.n += 1;
        let s = if self.channels == 2 {
            if channel == 0 {
                let l = self.inner.as_mut().and_then(Iterator::next).unwrap_or(0.0);
                let amount = f32::from_bits(self.karaoke.load(Ordering::Relaxed)).clamp(0.0, 1.0);
                if amount > 0.005 {
                    let r = self.inner.as_mut().and_then(Iterator::next).unwrap_or(0.0);
                    let mid = 0.5 * (l + r);
                    self.karaoke_lp += self.lp_alpha * (mid - self.karaoke_lp);
                    let mid_hi = mid - self.karaoke_lp;
                    let keep = 1.0 - amount;
                    let out_l = (l - mid) + self.karaoke_lp + mid_hi * keep;
                    let out_r = (r - mid) + self.karaoke_lp + mid_hi * keep;
                    self.karaoke_pending_r = Some(out_r);
                    out_l
                } else {
                    self.karaoke_pending_r = None;
                    l
                }
            } else if let Some(r) = self.karaoke_pending_r.take() {
                r
            } else {
                self.inner.as_mut().and_then(Iterator::next).unwrap_or(0.0)
            }
        } else {
            self.inner.as_mut().and_then(Iterator::next).unwrap_or(0.0)
        };
        Some(self.limiter.process(self.eq.process(s, channel), channel))
    }
}

impl rodio::Source for Bridge {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> rodio::ChannelCount {
        self.inner.as_ref().map_or(std::num::NonZero::new(self.channels.max(1)).unwrap(), |s| s.channels())
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        self.inner.as_ref().map_or(std::num::NonZero::new(48_000).unwrap(), |s| s.sample_rate())
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        if let Some(mut source) = self.inner.take() {
            if self.karaoke_pending_r.is_none() {
                while !self.n.is_multiple_of(self.channels.max(1) as u64) {
                    source.next();
                    self.n += 1;
                }
            }
            *self.slot.lock().unwrap() = Some(source);
        }
    }
}

/// How often to look for a new default device while playing.
const DEVICE_CHECK: Duration = Duration::from_secs(1);

pub fn spawn(volume: f32, log_volume: bool, device: Option<String>, events: Sender<AudioEvent>, wake: impl Fn() + Send + 'static) -> AudioHandle {
    let (tx, rx) = unbounded();
    let status = Arc::new(AudioStatus::default());
    status.volume.store(volume.to_bits(), Ordering::Relaxed);
    status.log_volume.store(log_volume, Ordering::Relaxed);
    let st = status.clone();
    std::thread::Builder::new()
        .name("audio".into())
        .spawn({
            let tx = tx.clone();
            move || run(rx, tx, st, volume, device, events, wake)
        })
        .expect("spawn audio thread");
    AudioHandle { tx, status }
}

fn run(
    rx: Receiver<AudioCmd>,
    tx: Sender<AudioCmd>,
    status: Arc<AudioStatus>,
    volume: f32,
    device: Option<String>,
    events: Sender<AudioEvent>,
    wake: impl Fn(),
) {
    let mut output = Output::new(tx.clone(), &status, device);
    if output.sink.is_none() {
        let _ = events.send(AudioEvent::Error("No audio output device".into()));
        wake();
    }
    let mut player = Player::connect_new(&output.mixer);
    player.set_volume(slider_gain(&status, volume));
    // The playing source's fade-out control (see `Meter`).
    let mut fade_out = Arc::new(AtomicU32::new(0));
    // Songs fading out under the current one (more than one only for a moment).
    let mut fading: Vec<Fading> = Vec::new();
    // Whether `Ending` went out for this generation.
    let mut ending_sent = false;
    // Set when the user explicitly seeks into the crossfade zone near the end
    // of a track so we don't force an unwanted crossfade.
    let mut skip_natural_fade = false;
    // The playing song's length. Not `status.duration()` at a handoff: the UI has
    // already put the next song's there.
    let mut length: Option<Duration> = None;

    // Generation of the source currently in the player (0 = nothing loaded).
    let mut current: u64 = 0;
    let mut shared: Option<Arc<Shared>> = None;
    // The playing source's clock.
    let mut wire: Arc<Wire> = Default::default();
    // Where the mix into the next song is to start, and the song it was worked out for.
    let mut planned: Option<(u64, *const Shared, Option<f32>)> = None;
    // Whether the playing decoder can seek in place (it indexed the whole file).
    let mut seekable = false;
    // Latest seek; a slower, older seek's decoder must not land after a newer one.
    let mut seek_seq: u64 = 0;
    let seek_job: Arc<std::sync::Mutex<Option<SeekJob>>> = Default::default();
    let seek_busy = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // Dev hook: YTM_DEVICE_LOST=<secs> acts as if the output device disconnected that
    // long into the first song (the error callback firing for a device that's gone).
    let mut dev_lost = std::env::var("YTM_DEVICE_LOST").ok().and_then(|v| v.parse::<f32>().ok()).map(Duration::from_secs_f32);
    let mut pause_at: Option<Instant> = None;
    loop {
        // Poll at 20 ms while waiting for the per-sample pause fade to reach silence, 100 ms while playing, idle otherwise.
        let timeout = if let Some(deadline) = pause_at {
            deadline.saturating_duration_since(Instant::now()).min(Duration::from_millis(20))
        } else if (current != 0 || !fading.is_empty()) && !player.is_paused() {
            Duration::from_millis(100)
        } else {
            Duration::from_secs(3600)
        };
        match rx.recv_timeout(timeout) {
            Ok(AudioCmd::Start { generation, decoder, shared: s, at }) => {
                pause_at = None;
                status.pp_paused.store(false, Ordering::Relaxed);
                if generation != status.wanted_gen.load(Ordering::Relaxed) {
                    log::debug!("audio: dropping stale generation {generation}");
                    continue;
                }
                log::debug!("audio: start generation {generation}");
                if output.sink.is_none() || output.default_changed() {
                    output.open(tx.clone(), &status);
                }
                player.clear();
                let gain = norm_gain(&status, Some(&s));
                log::info!("audio: loudness {:?} dB, normalization gain {gain:.3}", s.loudness_db);
                player.set_volume(slider_gain(&status, f32::from_bits(status.volume.load(Ordering::Relaxed))) * gain);
                // Fade in only over a song still playing, both over the same length.
                fading.retain(|f| !f.player.empty());
                let skip_len = status.crossfade_ms.load(Ordering::Relaxed);
                let mut natural_len = mix_ms(&status, length);
                let mut fade_in = 0;
                // On the beat, when both songs' beats are known and go together.
                let mut beat = None;
                wire = Wire::starting(at.as_secs_f64());
                let mut song = Bend::new(decoder, wire.clone());
                if status.automix.load(Ordering::Relaxed)
                    && at.is_zero()
                    && let Some(f) = fading.iter_mut().find(|f| f.waiting.is_some() && f.natural)
                    && let Some((a, b)) = f.shared.as_ref().and_then(|a| a.study()).zip(s.study())
                    && let mix = crate::beats::plan(a, b, f.wire.secs() as f32)
                    && {
                        // Takes a moment, so when to start is worked out after it.
                        let blend = crate::beats::blend(a, b);
                        natural_len = (blend.len * 1000.0) as u32;
                        song.leave_out(mix.map_or(blend.in_at, |p| p.in_at) as f64);
                        true
                    }
                    && let Some(p) = mix.and_then(|p| p.late(f.wire.secs() as f32 + 0.2))
                {
                    fade_in = (p.len * 1000.0) as u32;
                    log::info!("audio: mixing generation {generation} in on the beat: {p:?}");
                    f.waiting = None;
                    f.wire.cue_at(p.out_at as f64);
                    f.out.store(fade_in | AUTOMIX_FADE | BEAT_FADE, Ordering::Relaxed);
                    beat = Some((f.wire.clone(), p));
                }
                for f in fading.iter_mut().filter(|f| f.waiting.is_some()) {
                    // A song that ended on its own gets the full phrase; a skip stays quick.
                    fade_in = f.start(if f.natural { natural_len } else { skip_len }, status.automix.load(Ordering::Relaxed));
                    log::info!("audio: crossfade into generation {generation} over {fade_in} ms{}", if f.natural { "" } else { " (skipped)" });
                }
                if fade_in == 0 && at.is_zero() && status.automix.load(Ordering::Relaxed) {
                    // The song before had already ended, or nothing was playing.
                    log::info!("audio: generation {generation} starts without a mix");
                }
                fade_out = Arc::new(AtomicU32::new(0));
                let mix = fade_in > 0 && status.automix.load(Ordering::Relaxed);
                status.bpm.store(s.tempo.get().copied().flatten().unwrap_or(0.0).to_bits(), Ordering::Relaxed);
                status.mix_duration_ms.store(fade_in, Ordering::Relaxed);
                status.mix_active.store(mix, Ordering::Relaxed);
                status.mix_generation.store(generation, Ordering::Release);
                if let Some((out, p)) = beat {
                    let song = song.at_speed(p.speed, p.len, p.len);
                    player.append(Meter::new(song, status.clone(), 0, fade_out.clone(), true, s.tempo.clone()).wired(wire.clone()).on_beat(out, p.out_at as f64, fade_in));
                } else {
                    player.append(Meter::new(song, status.clone(), fade_in, fade_out.clone(), mix, s.tempo.clone()).wired(wire.clone()));
                }
                status.mix_entry_ms.store((wire.secs() * 1000.0) as u32, Ordering::Relaxed);
                status.set_position(wire.position().as_millis() as u64);
                planned = None;
                status.plan_ms.store(0, Ordering::Relaxed);
                status.blend_ms.store(0, Ordering::Relaxed);
                if status.automix.load(Ordering::Relaxed) {
                    crate::beats::study(s.clone());
                }
                player.play();
                // 0 means the stream didn't say; keep the length the UI already knows.
                if s.duration_ms > 0 {
                    status.duration_ms.store(s.duration_ms, Ordering::Relaxed);
                }
                length = status.duration();
                if let Some(old) = shared.replace(s.clone())
                    && !Arc::ptr_eq(&old, &s)
                {
                    old.cancel();
                }
                current = generation;
                seekable = !at.is_zero();
                ending_sent = false;
                skip_natural_fade = false;
                status.playing.store(true, Ordering::Relaxed);
            }
            Ok(AudioCmd::Replace { generation, seek, decoder, at, seekable: s }) => {
                if generation != current || seek != seek_seq {
                    continue;
                }
                log::debug!("audio: seek to {at:?} via new decoder (seekable: {s})");
                seekable = s;
                let paused = player.is_paused();
                player.clear();
                fade_out = Arc::new(AtomicU32::new(0));
                let analysis = shared.as_ref().expect("a current generation has a stream").tempo.clone();
                wire = Wire::starting(at.as_secs_f64());
                player.append(Meter::new(Bend::new(decoder, wire.clone()), status.clone(), 0, fade_out.clone(), false, analysis).wired(wire.clone()));
                if !paused {
                    player.play();
                }
            }
            Ok(AudioCmd::Pause) => {
                log::debug!("audio: pause at {:?}", wire.position());
                status.playing.store(false, Ordering::Relaxed);
                wake();
                if !player.is_paused() {
                    status.pp_paused.store(true, Ordering::Relaxed);
                    pause_at = Some(Instant::now() + Duration::from_millis(215));
                }
            }
            Ok(AudioCmd::Resume) => {
                log::debug!("audio: resume (generation {current})");
                if current != 0 {
                    // Headphones may have come back (or gone) while paused.
                    if output.sink.is_none() || output.default_changed() {
                        output.open(tx.clone(), &status);
                    }
                    pause_at = None;
                    status.pp_paused.store(false, Ordering::Relaxed);
                    if player.is_paused() {
                        player.play();
                        fading.iter().for_each(|f| f.player.play());
                    }
                    status.playing.store(true, Ordering::Relaxed);
                    wake();
                }
            }
            // One crossfade at a time: skipping again mid-fade cuts over (below) instead
            // of piling a third song on.
            Ok(AudioCmd::Handoff)
                if mix_ms(&status, length) > 0
                    && current != 0
                    && !player.is_paused()
                    && !player.empty()
                    && fading.iter().all(|f| f.player.empty()) =>
            {
                // Keeps playing at full volume until the next song starts (see `Start`).
                let left = length.map(|d| d.saturating_sub(wire.position()));
                log::debug!("audio: handing off from generation {current}, {left:?} left");
                let old = std::mem::replace(&mut player, Player::connect_new(&output.mixer));
                fading.push(Fading { player: old, wire: wire.clone(), shared: shared.take(), out: fade_out.clone(), waiting: Some((Instant::now(), left)), natural: ending_sent });
                current = 0;
                status.playing.store(false, Ordering::Relaxed);
                status.set_position(0);
            }
            Ok(cmd @ (AudioCmd::Stop | AudioCmd::Handoff)) => {
                if matches!(cmd, AudioCmd::Handoff) {
                    // Skipping again mid-crossfade: everything playing goes, quickly enough
                    // to sound like a cut but without a click, and the next song comes in
                    // at full volume.
                    for f in fading.iter_mut() {
                        f.waiting = None;
                        f.out.store(QUICK_FADE_MS, Ordering::Relaxed);
                    }
                    log::debug!("audio: skipped mid-crossfade, cutting over");
                    if current != 0 && !player.is_paused() && !player.empty() {
                        fade_out.store(QUICK_FADE_MS, Ordering::Relaxed);
                        let old = std::mem::replace(&mut player, Player::connect_new(&output.mixer));
                        fading.push(Fading { player: old, wire: wire.clone(), shared: shared.take(), out: fade_out.clone(), waiting: None, natural: false });
                    } else {
                        player.clear();
                    }
                } else {
                    player.clear();
                    fading.clear();
                }
                current = 0;
                status.mix_active.store(false, Ordering::Relaxed);
                status.mix_generation.store(0, Ordering::Release);
                // Also stops a seek still waiting on this download.
                if let Some(old) = shared.take() {
                    old.cancel();
                }
                status.playing.store(false, Ordering::Relaxed);
                status.set_position(0);
            }
            Ok(cmd @ (AudioCmd::Seek(_) | AudioCmd::SeekLive { .. })) => {
                let (pos, live) = match cmd {
                    AudioCmd::SeekLive { pos, at } => (pos + at.elapsed(), Some((pos, at))),
                    AudioCmd::Seek(pos) => (pos, None),
                    _ => unreachable!(),
                };
                seek_seq += 1;
                if current == 0 {
                    continue;
                }
                // Seeking ends a crossfade: the new song alone from here.
                for f in &fading {
                    f.out.store(QUICK_FADE_MS, Ordering::Relaxed);
                }
                let crossfade = Duration::from_secs_f32(mix_window(&status, length));
                skip_natural_fade = !crossfade.is_zero() && length.is_some_and(|d| pos + crossfade >= d);
                if !skip_natural_fade {
                    ending_sent = false;
                }
                // A seekable decoder already indexed the (fully downloaded) file.
                if seekable && player.try_seek(pos).is_ok() {
                    log::debug!("audio: seek to {pos:?} in place");
                    status.set_position(pos.as_millis() as u64);
                    continue;
                }
                // The playing decoder was opened non-seekable for a fast start. Build a
                // seekable one over the same buffer off-thread (it needs every fragment
                // header, so it may wait for the download) and swap it in. Back to the
                // start, a fresh non-seekable decoder is enough and opens at once.
                if let Some(s) = shared.clone() {
                    // One builder at a time, always for the latest seek: a burst of seeks
                    // (a jam catching up) mustn't pile up threads waiting on the download.
                    *seek_job.lock().unwrap() = Some(SeekJob { shared: s, pos, live, generation: current, seek: seek_seq });
                    if !seek_busy.swap(true, Ordering::AcqRel) {
                        let (job, busy, tx, events) = (seek_job.clone(), seek_busy.clone(), tx.clone(), events.clone());
                        std::thread::spawn(move || {
                            loop {
                                let next = job.lock().unwrap().take();
                                match next {
                                    Some(j) => build_seek(j, &tx, &events),
                                    None => {
                                        busy.store(false, Ordering::Release);
                                        // A seek that came in just now finds `busy` already false, or is taken here.
                                        if job.lock().unwrap().is_none() || busy.swap(true, Ordering::AcqRel) {
                                            break;
                                        }
                                    }
                                }
                            }
                        });
                    }
                }
            }
            Ok(AudioCmd::DeviceLost) => {
                let was = output.device.clone();
                output.open(tx.clone(), &status);
                // The device itself went away, not a hiccup on the same one: pause, as
                // unplugging headphones does, rather than carry on out of the speakers.
                if output.device != was && !player.is_paused() && (current != 0 || !fading.is_empty()) {
                    log::info!("audio: output device gone, pausing");
                    player.pause();
                    fading.iter().for_each(|f| f.player.pause());
                    status.playing.store(false, Ordering::Relaxed);
                    wake();
                }
            }
            Ok(AudioCmd::SetDevice(id)) => {
                log::info!("audio: output device set to {id:?}");
                output.preferred = id;
                if output.default_changed() || output.sink.is_none() {
                    output.open(tx.clone(), &status);
                }
            }
            Ok(AudioCmd::Volume(v)) => {
                let v = slider_gain(&status, v);
                player.set_volume(v * norm_gain(&status, shared.as_deref()));
                for f in &fading {
                    f.player.set_volume(v * norm_gain(&status, f.shared.as_deref()));
                }
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
        }

        if let Some(deadline) = pause_at
            && Instant::now() >= deadline
        {
            player.pause();
            fading.iter().for_each(|f| f.player.pause());
            pause_at = None;
        }

        if current != 0 && dev_lost.is_some_and(|at| wire.position() >= at) {
            dev_lost = None;
            log::info!("audio: dev hook: output device lost");
            output.sink = None;
            output.device = Some("dev-hook-gone".into());
            output.lost.store(true, Ordering::Relaxed);
            let _ = tx.send(AudioCmd::DeviceLost);
        }
        // Follow the default device while playing (headphones connecting take over).
        // A failed device is `DeviceLost`'s to handle (it decides whether to pause).
        if (current != 0 || !fading.is_empty())
            && !player.is_paused()
            && output.checked.elapsed() >= DEVICE_CHECK
            && !output.lost.load(Ordering::Relaxed)
            && (output.sink.is_none() || output.default_changed())
        {
            output.open(tx.clone(), &status);
        }
        if !fading.is_empty() {
            if let Some(f) = fading.iter().find(|f| f.natural) {
                status.sample_outgoing(f.wire.position(), !f.player.is_paused() && !f.player.empty());
            }
            // The next song is taking too long: don't hold this one up any longer.
            for f in fading.iter_mut().filter(|f| !status.automix.load(Ordering::Relaxed) && f.waiting.is_some_and(|(at, _)| at.elapsed() > HANDOFF_WAIT)) {
                let len = if f.natural { mix_ms(&status, length) } else { status.crossfade_ms.load(Ordering::Relaxed) };
                log::debug!("audio: next song not ready, fading out over {} ms", f.start(len, status.automix.load(Ordering::Relaxed)));
            }
            fading.retain(|f| !f.player.empty());
            if fading.is_empty() {
                status.mix_active.store(false, Ordering::Relaxed);
                wake();
                log::debug!("audio: crossfade done");
            }
        }
        if current != 0 {
            let pos = wire.position();
            status.set_position(pos.as_millis() as u64);
            // Start the next song early, to crossfade into it. Not for songs barely
            // longer than the fade.
            // The whole song's tempo, once it's measured, beats the first seconds' guess.
            if let Some(g) = shared.as_ref().and_then(|s| s.study()).and_then(|s| s.head.grid).filter(crate::beats::Grid::sure) {
                status.bpm.store(g.bpm.to_bits(), Ordering::Relaxed);
            }
            // Work the mix out once both songs have been listened to.
            if status.automix.load(Ordering::Relaxed)
                && !ending_sent
                && let Some(a) = shared.as_ref().and_then(|s| s.study())
                && let Some(next) = status.next.lock().unwrap().clone().filter(|n| shared.as_ref().is_none_or(|s| !Arc::ptr_eq(n, s)))
                && let Some(b) = next.study()
                && planned.is_none_or(|p| p.0 != current || p.1 != Arc::as_ptr(&next))
            {
                let mix = crate::beats::plan(a, b, 0.0);
                let blend = crate::beats::blend(a, b);
                log::debug!("audio: the mix is to be {mix:?}, else {blend:?}");
                let at = Some(mix.map_or(blend.out_at, |p| p.out_at));
                planned = Some((current, Arc::as_ptr(&next), at));
                status.plan_ms.store(at.map_or(0, |t| (t * 1000.0) as u32), Ordering::Relaxed);
                status.blend_ms.store(if mix.is_some() { 0 } else { (blend.len * 1000.0) as u32 }, Ordering::Relaxed);
            }
            // The next song needs a moment to be ready for its beat.
            let lead = if status.plan_ms.load(Ordering::Relaxed) > 0 && status.blend_ms.load(Ordering::Relaxed) == 0 { 1.5 } else { 0.0 };
            let crossfade = Duration::from_secs_f32(mix_window(&status, length) + lead);
            if !ending_sent
                && !skip_natural_fade
                && !crossfade.is_zero()
                && let Some(d) = length
                && d > crossfade * 2
                && pos + crossfade >= d
                && shared.as_ref().is_some_and(|s| s.error().is_none())
            {
                ending_sent = true;
                status.sample_outgoing(pos, !player.is_paused());
                let _ = events.send(AudioEvent::Ending { generation: current });
                wake();
            }
            if player.empty() {
                // A failed download ends the decoder early: that's not the song ending.
                let event = match shared.as_ref().and_then(|s| s.error()) {
                    Some(reason) => AudioEvent::Interrupted { generation: current, at: wire.position(), reason },
                    None => AudioEvent::Finished { generation: current },
                };
                let _ = events.send(event);
                current = 0;
                shared = None;
                status.playing.store(false, Ordering::Relaxed);
                wake();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outgoing_clock_survives_incoming_position_reset() {
        let status = AudioStatus::default();
        status.sample_outgoing(Duration::from_secs(180), false);
        status.set_position(0);
        assert_eq!(status.outgoing_position(), Duration::from_secs(180));
        status.set_position(2500);
        assert_eq!(status.outgoing_position(), Duration::from_secs(180));
    }

    #[test]
    fn paused_outgoing_clock_does_not_extrapolate() {
        let status = AudioStatus::default();
        status.sample_outgoing(Duration::from_secs(42), false);
        status.outgoing_sampled_at.store(0, Ordering::Relaxed);
        assert!(!status.outgoing_playing());
        assert_eq!(status.outgoing_position(), Duration::from_secs(42));
    }

    #[test]
    fn crossfade_ramps_mirror_each_other_and_end_the_fading_song() {
        use std::num::NonZero;
        // 1 kHz mono of full-scale samples: 1 ms = 1 sample.
        let ones = || rodio::buffer::SamplesBuffer::new(NonZero::new(1).unwrap(), NonZero::new(1000).unwrap(), vec![1.0; 1000]);
        let status = Arc::new(AudioStatus::default());
        let out = Arc::new(AtomicU32::new(0));
        let mut incoming = Meter::new(ones(), status.clone(), 100, Arc::new(AtomicU32::new(0)), false, Default::default());
        let mut outgoing = Meter::new(ones(), status, 0, out.clone(), false, Default::default());
        assert_eq!(outgoing.next(), Some(1.0));
        out.store(100, Ordering::Relaxed);
        let (a, b): (Vec<f32>, Vec<f32>) = (0..100).map(|_| (incoming.next().unwrap(), outgoing.next().unwrap())).unzip();
        assert_eq!(a[0], 0.0);
        assert_eq!(b[0], 1.0);
        // One comes up exactly as the other goes down.
        for (x, y) in a.iter().zip(&b) {
            assert!((x + y - 1.0).abs() < 1e-4);
        }
        assert!((b[50] - 0.5).abs() < 1e-4);
        assert_eq!(incoming.next(), Some(1.0));
        assert_eq!(outgoing.next(), None);
    }

    #[test]
    fn automix_envelopes_hold_then_exchange_at_sixty_five_percent() {
        use std::num::NonZero;
        let ones = || rodio::buffer::SamplesBuffer::new(NonZero::new(1).unwrap(), NonZero::new(1000).unwrap(), vec![1.0; 1000]);
        let status = Arc::new(AudioStatus::default());
        let out = Arc::new(AtomicU32::new(0));
        let mut incoming = Meter::new(ones(), status.clone(), 100, Arc::new(AtomicU32::new(0)), true, Default::default());
        let mut outgoing = Meter::new(ones(), status, 0, out.clone(), false, Default::default());
        assert_eq!(outgoing.next(), Some(1.0));
        out.store(100 | AUTOMIX_FADE, Ordering::Relaxed);
        let (a, b): (Vec<f32>, Vec<f32>) = (0..100).map(|_| (incoming.next().unwrap(), outgoing.next().unwrap())).unzip();
        // The outgoing song keeps the floor through the first third of the overlap.
        assert_eq!(a[25], 0.0);
        assert_eq!(b[25], 1.0);
        // Then one mirrored swap, with no gap and no step at either end.
        for (x, y) in a.iter().zip(&b) {
            assert!((x + y - 1.0).abs() < 1e-4);
        }
        assert!((a[65] - 0.5).abs() < 1e-4);
        assert_eq!(incoming.next(), Some(1.0));
        assert_eq!(outgoing.next(), None);
    }

    /// Real songs through the real chain: the hits of both must fall together in the mix.
    #[test]
    #[ignore]
    fn live_mixes_meet_on_the_beat() {
        use crate::beats::{measure_song, plan, tests::apart};
        use std::num::NonZero;
        let dir = std::path::PathBuf::from(std::env::var("BEATS_DIR").unwrap());
        let names = std::fs::read_to_string(dir.join("songs.txt")).unwrap();
        let songs: Vec<_> = std::thread::scope(|s| {
            let jobs: Vec<_> = names.lines().map(|l| {
                let f: Vec<&str> = l.split('|').collect();
                let path = dir.join(format!("{}.pcm", f[0]));
                s.spawn(move || {
                    let raw: Vec<f32> = std::fs::read(path).ok()?.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
                    let study = measure_song(&raw[1..], raw[0]);
                    let show = |d: &[[f32; 2]]| d.chunks_exact(4).take(12).map(|b| b.iter().map(|h| format!("{:.0}{:.0} ", h[0] * 9.0, h[1] * 9.0)).collect::<String>()).collect::<Vec<_>>().join("|");
                    println!("drums {:16} in  {}\ndrums {:16} out {}", f[2], show(&study.head.drums), "", show(&study.tail.drums[study.tail.drums.len().saturating_sub(64)..]));
                    Some((f[2], raw, study))
                })
            }).collect();
            jobs.into_iter().filter_map(|j| j.join().unwrap()).collect()
        });
        let (mut good, mut all) = (0, 0);
        for (an, a, sa) in &songs {
            for (bn, b, sb) in &songs {
                let Some(p) = plan(sa, sb, 0.0).filter(|_| an != bn) else { continue };
                let src = |x: &[f32], from: usize| rodio::buffer::SamplesBuffer::new(NonZero::new(1).unwrap(), NonZero::new(x[0] as u32).unwrap(), x[1 + from..].to_vec());
                let status = Arc::new(AudioStatus::default());
                let from = ((p.out_at - 1.0) * a[0]) as usize;
                let (wa, wb) = (Wire::starting(from as f64 / a[0] as f64), Wire::starting(0.0));
                let len = (p.len * 1000.0) as u32;
                let mut song = Bend::new(src(b, 0), wb.clone());
                song.leave_out(p.in_at as f64);
                let mut inc = Meter::new(song.at_speed(p.speed, p.len, p.len), status.clone(), 0, Default::default(), true, Default::default()).on_beat(wa.clone(), p.out_at as f64, len);
                let mut out = Meter::new(Bend::new(src(a, from), wa.clone()), status, 0, Arc::new(AtomicU32::new(len | AUTOMIX_FADE | BEAT_FADE)), false, Default::default()).wired(wa.clone());
                wa.cue_at(p.out_at as f64);
                let (mut x, mut y) = (Vec::new(), Vec::new());
                while let Some(s) = out.next() {
                    x.push(s);
                    y.push(inc.next().unwrap());
                }
                let skip = a[0] as usize;
                let (x, y) = (&x[skip..], &y[skip..]);
                let n = x.len();
                let mid = n / 8..n * 7 / 8;
                let (off, fit) = apart(&x[mid.clone()], &y[mid], a[0], 60.0 / sa.tail.grid.unwrap().bpm);
                all += 1;
                // Hits between the beats (a hi-hat) may answer the other song's as strongly.
                let half = 30_000.0 / sa.tail.grid.unwrap().bpm;
                good += (off.abs() < 35.0 || (off.abs() - half).abs() < 35.0) as u32;
                println!("{an:16} > {bn:16} out {:6.1}/{:5.1} in {:4.1} len {:4.1} speed {:.3} fit {:.2} shift {} | off {off:5.0} ms fit {fit:.2}", p.out_at, sa.secs, p.in_at, p.len, p.speed, p.fit, p.shift);
            }
        }
        println!("{good} of {all} on the beat");
    }

    #[test]
    fn transition_fx_are_dry_outside_the_blend_and_keep_channels_separate() {
        let mut fx = MixFx::new(48_000, 2).unwrap();
        for i in 0..48_000 {
            let input = (i as f32 * 0.03).sin() * 0.5;
            assert_eq!(fx.process(input, None), input);
            assert_eq!(fx.process(0.0, None), 0.0);
        }
        fx.begin(120.0);
        let mut difference = 0.0;
        for frame in 0..48_000 {
            let input = (frame as f32 * 0.03).sin() * 0.5;
            let ramp = Some(Ramp::MixOut { from: 1.0, at: frame * 2, len: 96_000 });
            let left = fx.process(input, ramp);
            let right = fx.process(0.0, ramp);
            assert!(left.is_finite() && left.abs() < 1.0);
            assert_eq!(right, 0.0);
            difference += (left - input).abs();
        }
        assert!(difference > 10.0);
        assert_eq!(fx.process(0.25, None), 0.25);
        assert_eq!(fx.process(-0.25, None), -0.25);
    }

    #[test]
    fn only_one_song_sings_during_a_mix() {
        use std::num::NonZero;
        let rate = 48_000;
        // A frame's left and right: a voice in the middle, or an instrument to one side.
        let song = |hz: f32, middle: bool| {
            let v = (0..rate * 2).flat_map(|i| {
                let s = (i as f32 * hz * std::f32::consts::TAU / rate as f32).sin() * 0.3;
                [s, if middle { s } else { -s }]
            });
            rodio::buffer::SamplesBuffer::new(NonZero::new(2).unwrap(), NonZero::new(rate).unwrap(), v.collect::<Vec<_>>())
        };
        // How loud a two-second song still is around `x` of a mix, next to its fade alone.
        let level = |hz: f32, middle: bool, incoming: bool, x: f32| {
            let status = Arc::new(AudioStatus::default());
            status.automix.store(true, Ordering::Relaxed);
            let len = 2000;
            let mut m = Meter::new(song(hz, middle), status, 0, Arc::new(AtomicU32::new(if incoming { 0 } else { len | AUTOMIX_FADE | BEAT_FADE })), false, Arc::new(OnceLock::from(None)));
            if incoming {
                m.ramp = Some(Ramp::BeatIn { at: 0, len: m.samples(len) });
            }
            let out: Vec<f32> = m.by_ref().collect();
            let at = (x * out.len() as f32) as usize;
            let gain = beat_gain(if incoming { x } else { 1.0 - x });
            out[at - 2000..at + 2000].iter().fold(0.0f32, |a, s| a.max(s.abs())) / (0.3 * gain)
        };
        // The next song's voice waits, and the last one's is gone after the middle.
        assert!(level(1000.0, true, true, 0.3) < 0.3 && level(1000.0, true, false, 0.7) < 0.3);
        assert!(level(1000.0, true, true, 0.8) > 0.9 && level(1000.0, true, false, 0.2) > 0.9);
        // What isn't in the middle plays on.
        assert!(level(1000.0, false, true, 0.3) > 0.7 && level(1000.0, false, false, 0.7) > 0.7);
    }

    /// Real sung songs over each other: how much of either voice is left, and that the mix
    /// doesn't get thin where they change over.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "downloads songs"]
    async fn live_voices_take_turns() {
        use std::num::NonZero;
        let dir = std::path::PathBuf::from(std::env::var("BEATS_DIR").unwrap());
        let api = Arc::new(crate::ytmapi::Api::new(&dir));
        let mut jobs = tokio::task::JoinSet::new();
        for (id, name) in [("rYEDA3JcQqw", "Rolling in the Deep"), ("hLQl3WQQoQ0", "Someone Like You"), ("OPf0YbXqDm0", "Uptown Funk"), ("Zi_XLOBDo_Y", "Billie Jean")] {
            let api = api.clone();
            jobs.spawn(async move {
                let http = reqwest::Client::new();
                let vd = api.visitor_data(false).await.unwrap();
                let mut s = crate::innertube::audio_stream(&http, id, &vd, false).await;
                for _ in 0..5 {
                    if s.is_err() {
                        s = crate::innertube::audio_stream(&http, id, &vd, false).await;
                    }
                }
                let s = s.unwrap();
                let shared = Shared::new(s.size, s.duration_ms, s.loudness_db, crate::stream::Format::from_opus(s.opus), None, false);
                crate::stream::download(http, s.url, crate::innertube::UA.to_owned(), shared.clone(), None, crate::stream::Ranging::Query).await;
                let d = stream::decoder(shared, false).unwrap();
                let rate = rodio::Source::sample_rate(&d).get();
                assert_eq!(rodio::Source::channels(&d).get(), 2);
                (name, rate, d.skip(rate as usize * 2 * 60).take(rate as usize * 2 * 8).collect::<Vec<f32>>())
            });
        }
        let songs = jobs.join_all().await;
        let run = |rate: u32, x: &[f32], incoming: bool, hold: bool| {
            let status = Arc::new(AudioStatus::default());
            status.automix.store(true, Ordering::Relaxed);
            let src = rodio::buffer::SamplesBuffer::new(NonZero::new(2).unwrap(), NonZero::new(rate).unwrap(), x.to_vec());
            let mut m = Meter::new(src, status, 0, Arc::new(AtomicU32::new(if incoming { 0 } else { 7900 | AUTOMIX_FADE | BEAT_FADE })), false, Arc::new(OnceLock::from(None)));
            if incoming {
                m.ramp = Some(Ramp::BeatIn { at: 0, len: m.samples(7900) });
            }
            if !hold {
                m.fx.as_mut().unwrap().voice_k = [0.0; 2];
            }
            m.collect::<Vec<f32>>()
        };
        let db = |x: f32| 10.0 * (x + 1e-9).log10();
        // Loudness in ten steps: all of it, or what's in the middle between 300 and 3000 Hz.
        let steps = |x: &[f32], rate: u32, voice: bool| -> Vec<f32> {
            let k = [300.0, 3000.0].map(|hz: f32| 1.0 - (-std::f32::consts::TAU * hz / rate as f32).exp());
            let mut f = [0.0f32; 2];
            let y: Vec<f32> = x.chunks_exact(2).map(|c| {
                let m = 0.5 * (c[0] + c[1]);
                f[0] += k[0] * (m - f[0]);
                f[1] += k[1] * (m - f[1]);
                if voice { (f[1] - f[0]).powi(2) } else { 0.5 * (c[0] * c[0] + c[1] * c[1]) }
            }).collect();
            y.chunks(y.len() / 10).take(10).map(|c| c.iter().sum::<f32>() / c.len() as f32).collect()
        };
        for (i, (an, ar, a)) in songs.iter().enumerate() {
            let (bn, br, b) = &songs[(i + 1) % songs.len()];
            println!("{an} > {bn}");
            for hold in [false, true] {
                let (x, y) = (run(*ar, a, false, hold), run(*br, b, true, hold));
                let (vx, vy) = (steps(&x, *ar, true), steps(&y, *br, true));
                let (tx, ty) = (steps(&x, *ar, false), steps(&y, *br, false));
                let show = |v: Vec<f32>| v.iter().map(|x| format!("{x:4.0}")).collect::<Vec<_>>().join(" ");
                println!("  hold {hold:5} quieter voice {} | whole mix {}", show(vx.iter().zip(&vy).map(|(x, y)| db(x.min(*y))).collect()), show(tx.iter().zip(&ty).map(|(x, y)| db(x + y)).collect()));
            }
        }
    }
    #[test]
    fn automix_repeat_and_flanger_are_audible() {
        let mut fx = MixFx::new(48_000, 1).unwrap();
        fx.begin(120.0);
        // Two thirds through the blend: the wet path is up.
        let ramp = Some(Ramp::MixOut { from: 1.0, at: 60_000, len: 100_000 });
        let out: Vec<f32> = (0..30_000).map(|i| fx.process(if i == 0 { 1.0 } else { 0.0 }, ramp)).collect();
        // The flanger's short comb copy sits a few dozen frames behind the impulse.
        let comb: f32 = out[20..200].iter().map(|x| x.abs()).sum();
        assert!(comb > 0.01, "no flanged comb after the impulse: {comb}");
        // The beat repeat brings the impulse back a half beat later (12,000 frames).
        let echo: f32 = out[11_950..12_060].iter().map(|x| x.abs()).sum();
        assert!(echo > 0.01, "no half-beat repeat: {echo}");
    }

    #[test]
    fn enabled_effects_finish_without_changing_the_incoming_position() {
        use std::num::NonZero;
        let rate = 48_000;
        let source = |step: f32| rodio::buffer::SamplesBuffer::new(
            NonZero::new(1).unwrap(),
            NonZero::new(rate).unwrap(),
            (0..rate * 2).map(|i| (i as f32 * step).sin() * 0.3).collect::<Vec<_>>(),
        );
        let status = Arc::new(AudioStatus::default());
        status.automix.store(true, Ordering::Relaxed);
        let out = Arc::new(AtomicU32::new(0));
        let mut incoming = Meter::new(source(0.04), status.clone(), 1000, Default::default(), true, Default::default());
        let mut outgoing = Meter::new(source(0.03), status, 0, out.clone(), false, Arc::new(OnceLock::from(Some(120.0))));
        assert!(incoming.fx.is_some() && outgoing.fx.is_some());
        assert_eq!(outgoing.by_ref().take(12_000).count(), 12_000);
        out.store(1000 | AUTOMIX_FADE, Ordering::Relaxed);
        for _ in 0..rate {
            let mixed = incoming.next().unwrap() + outgoing.next().unwrap();
            assert!(mixed.is_finite() && mixed.abs() < 1.0);
        }
        assert_eq!(outgoing.next(), None);
        assert_eq!(incoming.next(), Some((rate as f32 * 0.04).sin() * 0.3));
        assert!(incoming.ramp.is_none());
    }

    #[test]
    fn a_quick_fade_retains_the_effect_instead_of_jumping_to_dry() {
        let mut fx = MixFx::new(48_000, 1).unwrap();
        fx.begin(120.0);
        let mut before = 0.0;
        for at in 0..36_000 {
            before = fx.process(0.4, Some(Ramp::MixOut { from: 1.0, at, len: 48_000 }));
        }
        let after = fx.process(0.4, Some(Ramp::Out { from: 0.3, at: 0, len: 1920 }));
        assert!((after - before).abs() < 0.01);
        assert!((after - 0.4).abs() > 0.05);
    }

    #[test]
    fn transition_buffers_are_bounded_and_do_not_grow() {
        for rate in [8_000, 44_100, 48_000, 96_000, 192_000] {
            let mut fx = MixFx::new(rate, 2).unwrap();
            let bytes = fx.ring.capacity() * std::mem::size_of::<f32>();
            assert!(bytes <= FX_MAX_FRAMES * 2 * 4);
            let address = fx.ring.as_ptr();
            fx.begin(70.0);
            assert!(fx.beat <= (fx.ring.len() / fx.channels - 1) as f32);
            for at in 0..rate * 2 {
                fx.process(0.1, Some(Ramp::MixOut { from: 1.0, at, len: rate * 2 }));
            }
            assert_eq!(fx.ring.as_ptr(), address);
            assert_eq!(fx.ring.capacity() * 4, bytes);
        }
        assert!(MixFx::new(48_000, 9).is_none());
    }

    #[test]
    fn unknown_tempo_uses_a_finite_tail_and_seek_clears_history() {
        let mut fx = MixFx::new(48_000, 1).unwrap();
        fx.begin(0.0);
        assert!(!fx.rhythmic);
        let mut tail = 0.0;
        for at in 0..48_000 {
            let input = if at == 24_000 { 0.5 } else { 0.0 };
            let sample = fx.process(input, Some(Ramp::MixOut { from: 1.0, at, len: 48_000 }));
            assert!(sample.is_finite() && sample.abs() <= 0.5);
            if at > 24_001 {
                tail += sample.abs();
            }
        }
        assert!(tail > 0.001);
        fx.reset();
        assert!(fx.ring.iter().all(|v| *v == 0.0));
        assert_eq!(fx.process(0.0, None), 0.0);
    }

    #[test]
    fn beats_that_clash_are_kept_apart() {
        let status = AudioStatus::default();
        status.automix.store(true, Ordering::Relaxed);
        status.bpm.store(120.0f32.to_bits(), Ordering::Relaxed);
        let long = Some(Duration::from_secs(300));
        assert_eq!(mix_ms(&status, long), AUTOMIX_MAX_MS);
        status.blend_ms.store(3500, Ordering::Relaxed);
        assert_eq!(mix_ms(&status, long), 3500);
    }

    #[test]
    fn tempo_analysis_finishes_once_even_for_silence() {
        for silence in [false, true] {
            let mut tempo = Tempo::new(20.0);
            let mut result = None;
            for i in 0..300 {
                result = tempo.push(if !silence && i % 25 == 0 { 1.0 } else { 0.0 });
            }
            assert!(tempo.done);
            if silence {
                assert!(result.is_none());
            } else {
                assert!((result.unwrap() - 120.0).abs() < 1.0);
            }
            let history = tempo.hist;
            for _ in 0..1000 {
                assert!(tempo.push(0.8).is_none());
            }
            assert_eq!(tempo.hist, history);
            assert_eq!(tempo.count, 300);
        }
    }

    #[test]
    fn replacing_a_decoder_reuses_its_completed_analysis() {
        use std::num::NonZero;
        for result in [Some(120.0), None] {
            let analysis = Arc::new(OnceLock::from(result));
            let source = rodio::buffer::SamplesBuffer::new(NonZero::new(2).unwrap(), NonZero::new(48_000).unwrap(), vec![0.0; 4096]);
            let status = Arc::new(AudioStatus::default());
            status.automix.store(true, Ordering::Relaxed);
            let mut meter = Meter::new(source, status, 0, Default::default(), false, analysis.clone());
            assert!(meter.tempo.done);
            assert_eq!(meter.by_ref().count(), 4096);
            assert_eq!(meter.tempo.count, 0);
            assert_eq!(analysis.get(), Some(&result));
        }
    }

    #[test]
    fn mix_status_is_bound_to_the_started_generation() {
        let status = AudioStatus::default();
        status.mix_duration_ms.store(12_345, Ordering::Relaxed);
        status.mix_active.store(true, Ordering::Relaxed);
        status.mix_generation.store(7, Ordering::Release);
        assert_eq!(status.mix_duration(6), None);
        assert_eq!(status.mix_duration(7), Some(12.345));
        assert!(status.mixing());
        status.mix_active.store(false, Ordering::Relaxed);
        assert!(!status.mixing());
    }

    #[test]
    fn normalization_balances_loud_and_quiet_tracks() {
        let status = AudioStatus::default();
        let loud = Shared::new(1, 0, Some(7.29), crate::stream::Format::Aac, None, false);
        let quiet = Shared::new(1, 0, Some(-4.0), crate::stream::Format::Aac, None, false);
        let unknown = Shared::new(1, 0, None, crate::stream::Format::Aac, None, false);
        status.normalize.store(true, Ordering::Relaxed);
        assert!((norm_gain(&status, Some(&loud)) - 0.432).abs() < 0.001);
        assert!((norm_gain(&status, Some(&quiet)) - 1.585).abs() < 0.002);
        assert_eq!(norm_gain(&status, Some(&unknown)), 1.0);
        assert_eq!(norm_gain(&status, None), 1.0);
        status.normalize.store(false, Ordering::Relaxed);
        assert_eq!(norm_gain(&status, Some(&loud)), 1.0);
    }

    #[test]
    fn log_volume_keeps_loudness_when_switched() {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let audio = AudioHandle { tx, status: Arc::new(AudioStatus::default()) };
        audio.set_volume(0.125);
        audio.set_log_volume(true);
        assert!((audio.volume() - 0.5).abs() < 1e-6);
        assert!((slider_gain(&audio.status, audio.volume()) - 0.125).abs() < 1e-6);
        audio.set_log_volume(true);
        assert!((audio.volume() - 0.5).abs() < 1e-6);
        audio.set_log_volume(false);
        assert!((audio.volume() - 0.125).abs() < 1e-6);
    }
}
