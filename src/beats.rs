//! What a DJ hears in a song: its beat grid, bars, key and energy, measured from the
//! audio with plain signal processing (no model). Automix lines songs up with it.

use std::f32::consts::TAU;

/// The rate everything is measured at, about (the real one is the song's over a whole number).
const RATE: u32 = 11_025;
const WIN: usize = 512;
const HOP: usize = 128;

/// Beats at an even spacing. Times are seconds into the song.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Grid {
    pub bpm: f32,
    /// The first beat that starts a bar.
    pub bar: f32,
    /// How far, on average, the music strays from the even spacing, in seconds.
    pub drift: f32,
    /// How clearly the beats stand out (1 is about where they can be trusted).
    pub clear: f32,
}

impl Grid {
    pub fn beat(&self) -> f32 {
        60.0 / self.bpm
    }

    /// Steady and clear enough to mix on.
    pub fn sure(&self) -> bool {
        self.clear >= 0.8 && self.drift <= 0.022
    }
}

/// A stretch of a song, measured.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Part {
    pub grid: Option<Grid>,
    /// 0..12 major from C, 12..24 minor from C.
    pub key: Option<u8>,
    /// Loudness, in dB, for each second from `from`.
    pub loud: Vec<f32>,
    pub from: f32,
    /// How hard the kick and the snare (with claps and hats) hit on each beat, 0 to 1,
    /// from the first bar on.
    #[serde(default)]
    pub drums: Vec<[f32; 2]>,
}

impl Part {
    /// Where its first bar starts.
    fn first_bar(&self, g: &Grid) -> f32 {
        let bar = 4.0 * g.beat();
        g.bar + ((self.from - g.bar) / bar - 0.001).ceil() * bar
    }

    /// The drums of the bars from `at` (a bar's start) on.
    fn drums_from(&self, g: &Grid, at: f32) -> &[[f32; 2]] {
        let i = ((at - self.first_bar(g)) / g.beat()).round().max(0.0) as usize;
        self.drums.get(i..).unwrap_or_default()
    }
}

/// Mixes interleaved samples down to mono at about `RATE`. Returns them and their rate.
pub struct Down {
    step: u32,
    channels: u32,
    sum: f32,
    n: u32,
    pub out: Vec<f32>,
    pub rate: f32,
}

impl Down {
    pub fn new(rate: u32, channels: u16) -> Self {
        let step = (rate as f32 / RATE as f32).round().max(1.0) as u32;
        Self { step, channels: channels.max(1) as u32, sum: 0.0, n: 0, out: Vec::new(), rate: rate as f32 / step as f32 }
    }

    pub fn push(&mut self, s: f32) {
        self.sum += s;
        self.n += 1;
        if self.n == self.step * self.channels {
            self.out.push(self.sum / self.n as f32);
            (self.sum, self.n) = (0.0, 0);
        }
    }
}

/// In-place radix-2 FFT.
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let (ws, wc) = (-TAU / len as f32).sin_cos();
        for start in (0..n).step_by(len) {
            let (mut c, mut s) = (1.0f32, 0.0f32);
            for k in start..start + len / 2 {
                let (a, b) = (re[k + len / 2] * c - im[k + len / 2] * s, re[k + len / 2] * s + im[k + len / 2] * c);
                (re[k + len / 2], im[k + len / 2]) = (re[k] - a, im[k] - b);
                re[k] += a;
                im[k] += b;
                (c, s) = (c * wc - s * ws, c * ws + s * wc);
            }
        }
        len <<= 1;
    }
}

fn hann(n: usize) -> Vec<f32> {
    (0..n).map(|i| 0.5 - 0.5 * (TAU * i as f32 / n as f32).cos()).collect()
}

/// How much starts at each step: everything, and the low end alone (kick and bass).
fn onsets(x: &[f32], rate: f32) -> (Vec<f32>, Vec<f32>) {
    let win = hann(WIN);
    let low = ((160.0 * WIN as f32 / rate) as usize).max(2);
    let mut last = vec![0.0f32; WIN / 2];
    let (mut all, mut bass) = (Vec::new(), Vec::new());
    let (mut re, mut im) = (vec![0.0; WIN], vec![0.0; WIN]);
    for (i, frame) in x.windows(WIN).step_by(HOP).enumerate() {
        for k in 0..WIN {
            re[k] = frame[k] * win[k];
            im[k] = 0.0;
        }
        fft(&mut re, &mut im);
        let (mut a, mut b) = (0.0, 0.0);
        for k in 1..WIN / 2 {
            let m = (1.0 + 20.0 * (re[k] * re[k] + im[k] * im[k]).sqrt()).ln();
            let up = if i == 0 { 0.0 } else { (m - last[k]).max(0.0) };
            last[k] = m;
            if k <= low { b += up } else { a += up }
        }
        all.push(a / (WIN / 2 - low) as f32 + 0.6 * b / low as f32);
        bass.push(b);
    }
    (level(&all), level(&bass))
}

/// Takes the slow swell out, keeps what stands out, and evens the scale.
fn level(x: &[f32]) -> Vec<f32> {
    let half = 40;
    let mut sum = vec![0.0f64; x.len() + 1];
    for (i, v) in x.iter().enumerate() {
        sum[i + 1] = sum[i] + *v as f64;
    }
    let out: Vec<f32> = (0..x.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(half), (i + half).min(x.len()));
            (x[i] - ((sum[b] - sum[a]) / (b - a) as f64) as f32).max(0.0)
        })
        .collect();
    let rms = (out.iter().map(|v| v * v).sum::<f32>() / out.len().max(1) as f32).sqrt();
    out.into_iter().map(|v| if rms > 1e-9 { (v / rms).min(4.0) } else { 0.0 }).collect()
}

fn at(x: &[f32], i: f32) -> f32 {
    let k = i as usize;
    if i < 0.0 || k + 1 >= x.len() {
        return 0.0;
    }
    let f = i - k as f32;
    x[k] * (1.0 - f) + x[k + 1] * f
}

/// How strongly `x` repeats `f` times a step.
fn pulse(x: &[f32], f: f32) -> f32 {
    let (s, c) = (TAU as f64 * f as f64).sin_cos();
    let (mut a, mut b, mut re, mut im) = (1.0f64, 0.0f64, 0.0f64, 0.0f64);
    for v in x {
        re += *v as f64 * a;
        im += *v as f64 * b;
        (a, b) = (a * c - b * s, a * s + b * c);
    }
    ((re * re + im * im).sqrt() / x.len() as f64) as f32
}

/// Mean of `x` on beats `period` apart from `phase`.
fn comb(x: &[f32], period: f32, phase: f32) -> f32 {
    let n = ((x.len() as f32 - 1.0 - phase) / period) as usize;
    (0..=n).map(|k| at(x, phase + k as f32 * period)).sum::<f32>() / (n + 1) as f32
}

/// The phase whose beats catch the most, and how much that is.
fn best_phase(x: &[f32], period: f32) -> (f32, f32) {
    let steps = (period * 2.0) as usize;
    let mut best = (0.0, -1.0);
    for i in 0..steps {
        let p = i as f32 * period / steps as f32;
        // A little to both sides too: a peak is a few steps wide.
        let v = comb(x, period, p) + 0.5 * (comb(x, period, p + 1.0) + if p >= 1.0 { comb(x, period, p - 1.0) } else { comb(x, period, p + period - 1.0) });
        if v > best.1 {
            best = (p, v);
        }
    }
    best
}

fn grid(x: &[f32], rate: f32, from: f32) -> Option<Grid> {
    let (all, bass) = onsets(x, rate);
    let fps = rate / HOP as f32;
    if all.len() < (fps * 12.0) as usize || all.iter().all(|v| *v == 0.0) {
        return None;
    }
    // Roughly: what spacing the music repeats at.
    let mean = all.iter().sum::<f32>() / all.len() as f32;
    let max = (fps * 4.2) as usize;
    let acf: Vec<f32> = (0..max).map(|lag| (lag..all.len()).map(|i| (all[i] - mean) * (all[i - lag] - mean)).sum::<f32>() / (all.len() - lag) as f32).collect();
    let mut rough: Vec<(f32, f32)> = Vec::new();
    let mut bpm = 62.0f32;
    while bpm < 190.0 {
        let t = fps * 60.0 / bpm;
        let v = at(&acf, t) + 0.8 * at(&acf, 2.0 * t) + 0.4 * at(&acf, 3.0 * t) + 0.8 * at(&acf, 4.0 * t);
        // The tempo people would tap.
        let prior = (-(bpm / 118.0).log2().powi(2) / (2.0 * 0.55 * 0.55)).exp();
        rough.push((v * prior, bpm));
        bpm *= 1.004;
    }
    let (score, guess) = rough.into_iter().max_by(|a, b| a.0.total_cmp(&b.0))?;
    if score <= 0.0 {
        return None;
    }
    // Where the kick is counts most for telling the beat from the offbeat.
    let hits: Vec<f32> = all.iter().zip(&bass).map(|(a, b)| a + 0.7 * b).collect();
    let level = hits.iter().sum::<f32>() / hits.len() as f32;
    // Exactly: the spacing the whole stretch stays in step with. Patterns across the beat
    // can pass for one, so what they'd stand for is tried too.
    let mut best: Option<(f32, f32, f32, f32)> = None;
    for ratio in [1.0, 1.5, 2.0 / 3.0, 4.0 / 3.0, 0.75, 2.0, 0.5] {
        let near = guess * ratio;
        if !(62.0..190.0).contains(&near) {
            continue;
        }
        // The first 45 s in wide steps, then all of it closely round the best one.
        let some = &all[..all.len().min((fps * 45.0) as usize)];
        let mut fine = (0.0, near);
        for (x, reach, step) in [(some, 25, 0.001), (&all[..], 12, 0.0002)] {
            let mid = fine.1;
            fine.0 = 0.0;
            for i in -reach..=reach {
                let b = mid * (1.0 + i as f32 * step);
                let f = b / 60.0 / fps;
                let v = pulse(x, f) + pulse(x, 2.0 * f) + 0.5 * pulse(x, 4.0 * f);
                if v > fine.0 {
                    fine = (v, b);
                }
            }
        }
        let bpm = fine.1;
        let (phase, _) = best_phase(&hits, fps * 60.0 / bpm);
        let clear = comb(&hits, fps * 60.0 / bpm, phase) - level;
        let fit = clear * (-(bpm / 118.0).log2().powi(2) / (2.0 * 0.8 * 0.8)).exp() * if ratio == 1.0 { 1.15 } else { 1.0 };
        if best.is_none_or(|b| fit > b.0) {
            best = Some((fit, bpm, phase, clear));
        }
    }
    let (_, bpm, phase, clear) = best?;
    let period = fps * 60.0 / bpm;
    // How each stretch of 8 bars lies against it, a quarter beat either way at most (an
    // offbeat that takes over for a while is the arrangement, not the tempo).
    let span = (period * 32.0) as usize;
    let mut off = Vec::new();
    for (i, part) in hits.chunks(span).enumerate() {
        if part.len() < span / 2 {
            continue;
        }
        let here = (phase - (i * span) as f32).rem_euclid(period);
        let reach = (period / 4.0) as i32 * 2;
        let (v, d) = (-reach..=reach).map(|k| k as f32 * 0.5).map(|d| (comb(part, period, (here + d).rem_euclid(period)), d)).max_by(|a, b| a.0.total_cmp(&b.0))?;
        if v > level * 1.5 {
            off.push((((i * span) as f32 + part.len() as f32 / 2.0) / fps, d / fps));
        }
    }
    if off.is_empty() {
        return None;
    }
    // A steady lean is the tempo a hair off: straighten it.
    let n = off.len() as f32;
    let (mt, md) = (off.iter().map(|o| o.0).sum::<f32>() / n, off.iter().map(|o| o.1).sum::<f32>() / n);
    let spread = off.iter().map(|o| (o.0 - mt).powi(2)).sum::<f32>();
    let lean = if off.len() > 3 { off.iter().map(|o| (o.0 - mt) * (o.1 - md)).sum::<f32>() / spread } else { 0.0 };
    let mid = md - lean * mt;
    let drift = off.iter().map(|o| (o.1 - mid - lean * o.0).abs()).sum::<f32>() / n;
    let bpm = bpm / (1.0 + lean);
    // The bar starts where the low end is the strongest.
    let bar = (0..4).map(|k| (comb(&bass, period * 4.0, phase + k as f32 * period) + 0.3 * comb(&all, period * 4.0, phase + k as f32 * period), k)).max_by(|a, b| a.0.total_cmp(&b.0)).map_or(0, |b| b.1);
    // A step is measured over a window: the beat lies about its middle.
    let first = (phase + bar as f32 * period + WIN as f32 / HOP as f32 * 0.5) / fps + mid;
    Some(Grid { bpm, bar: from + first.rem_euclid(240.0 / bpm), drift, clear })
}

/// The key by which notes sound how long (Krumhansl's profiles).
fn key(x: &[f32], rate: f32) -> Option<u8> {
    const N: usize = 4096;
    const MAJOR: [f32; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
    const MINOR: [f32; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];
    let win = hann(N);
    let mut chroma = [0.0f32; 12];
    let (mut re, mut im) = (vec![0.0; N], vec![0.0; N]);
    let bins: Vec<usize> = (0..N / 2)
        .map(|k| {
            let hz = k as f32 * rate / N as f32;
            if (65.0..2100.0).contains(&hz) { ((69.0 + 12.0 * (hz / 440.0).log2()).round() as usize) % 12 } else { 12 }
        })
        .collect();
    for frame in x.windows(N).step_by(N) {
        for k in 0..N {
            re[k] = frame[k] * win[k];
            im[k] = 0.0;
        }
        fft(&mut re, &mut im);
        let mag: Vec<f32> = (0..N / 2).map(|k| (re[k] * re[k] + im[k] * im[k]).sqrt()).collect();
        let mut now = [0.0f32; 12];
        for k in 1..N / 2 - 1 {
            // Notes are peaks; the rest is noise and drums.
            if bins[k] < 12 && mag[k] > mag[k - 1] && mag[k] >= mag[k + 1] {
                now[bins[k]] += mag[k].sqrt();
            }
        }
        let top = now.iter().copied().fold(0.0, f32::max);
        if top > 0.0 {
            (0..12).for_each(|i| chroma[i] += now[i] / top);
        }
    }
    let fit = |profile: &[f32; 12], root: usize| {
        let (mc, mp) = (chroma.iter().sum::<f32>() / 12.0, profile.iter().sum::<f32>() / 12.0);
        let (mut a, mut b, mut c) = (0.0, 0.0, 0.0);
        for i in 0..12 {
            let (x, y) = (chroma[(i + root) % 12] - mc, profile[i] - mp);
            a += x * y;
            b += x * x;
            c += y * y;
        }
        if b > 0.0 { a / (b * c).sqrt() } else { 0.0 }
    };
    let all = (0..24).map(|k| (fit(if k < 12 { &MAJOR } else { &MINOR }, k % 12), k as u8)).max_by(|a, b| a.0.total_cmp(&b.0))?;
    (all.0 > 0.45).then_some(all.1)
}

/// Measure a stretch of mono samples starting `from` seconds into the song.
pub fn measure(x: &[f32], rate: f32, from: f32) -> Part {
    let grid = grid(x, rate, from);
    Part { grid, ..sound(x, rate, from, grid) }
}

/// How hard the kick and the snare hit on each beat of `g` from `first` on.
fn drums(x: &[f32], rate: f32, from: f32, g: &Grid, first: f32) -> Vec<[f32; 2]> {
    let win = hann(WIN);
    let (mut re, mut im) = (vec![0.0; WIN], vec![0.0; WIN]);
    let mut last = [0.0f32; 2];
    let bin = |hz: f32| (hz * WIN as f32 / rate) as usize;
    let bands = [(2, bin(110.0)), (bin(1500.0), WIN / 2)];
    let hits: Vec<[f32; 2]> = x
        .windows(WIN)
        .step_by(HOP)
        .map(|frame| {
            for k in 0..WIN {
                re[k] = frame[k] * win[k];
                im[k] = 0.0;
            }
            fft(&mut re, &mut im);
            std::array::from_fn(|b| {
                let e = (bands[b].0..bands[b].1.max(bands[b].0 + 1)).map(|k| re[k] * re[k] + im[k] * im[k]).sum::<f32>().sqrt();
                (e - std::mem::replace(&mut last[b], e)).max(0.0)
            })
        })
        .collect();
    let fps = rate / HOP as f32;
    let mut out: Vec<[f32; 2]> = Vec::new();
    loop {
        let i = ((first + out.len() as f32 * g.beat() - from) * fps - WIN as f32 / HOP as f32 * 0.5).round() as isize;
        if i + 3 >= hits.len() as isize {
            break;
        }
        let near = &hits[(i - 3).max(0) as usize..(i + 4).max(0) as usize];
        out.push(std::array::from_fn(|b| near.iter().map(|h| h[b]).fold(0.0, f32::max)));
    }
    for b in 0..2 {
        let mut all: Vec<f32> = out.iter().map(|h| h[b]).collect();
        all.sort_by(f32::total_cmp);
        let top = all.get(all.len() * 9 / 10).copied().unwrap_or(0.0).max(1e-6);
        out.iter_mut().for_each(|h| h[b] = (h[b] / top).min(1.0));
    }
    out
}

/// The same with the beats already known.
fn sound(x: &[f32], rate: f32, from: f32, grid: Option<Grid>) -> Part {
    let loud = x.chunks(rate as usize).map(|c| 10.0 * (c.iter().map(|s| s * s).sum::<f32>() / c.len() as f32 + 1e-9).log10()).collect();
    let mut part = Part { grid, key: key(x, rate), loud, from, drums: Vec::new() };
    if let Some(g) = grid.filter(Grid::sure) {
        part.drums = drums(x, rate, from, &g, part.first_bar(&g));
    }
    part
}

/// How much of either end of a song is measured, in seconds.
const ENDS: f32 = 90.0;

/// Both ends of a song, measured: what mixing in and out of it needs.
#[derive(Clone, Debug, PartialEq)]
pub struct Study {
    pub head: Part,
    pub tail: Part,
    pub secs: f32,
}

/// Measure a whole song. One made to a click has the same beats throughout, and its fullest
/// parts tell where they are; the others go by what each end sounds like.
pub fn measure_song(x: &[f32], rate: f32) -> Study {
    let ends = (rate * ENDS) as usize;
    let start = x.len().saturating_sub(ends);
    let whole = grid(x, rate, 0.0).filter(|g| g.sure() && g.drift < 0.012);
    let part = |x: &[f32], from: f32| sound(x, rate, from, whole.or_else(|| grid(x, rate, from)));
    let (head, tail) = (part(&x[..x.len().min(ends)], 0.0), part(&x[start..], start as f32 / rate));
    Study { head, tail, secs: x.len() as f32 / rate }
}

/// Decode a song as it downloads and measure it, on a thread of its own. Unhurried, so a
/// game next to it doesn't notice.
pub fn study(shared: std::sync::Arc<crate::stream::Shared>) {
    // Long recordings (and hi-res files, which aren't kept whole) aren't worth it.
    if shared.duration_ms > 15 * 60_000 || shared.is_windowed() || !shared.take_study() {
        return;
    }
    let _ = std::thread::Builder::new().name("beats".into()).spawn(move || {
        let _quiet = Quiet::new();
        let Ok(d) = crate::stream::decoder(shared.clone(), false) else { return };
        let mut down = Down::new(rodio::Source::sample_rate(&d).get(), rodio::Source::channels(&d).get());
        // Holds the download open to its end: whoever plays the song needs all of it.
        let reader = crate::stream::StreamReader::new(shared.clone());
        for (i, s) in d.enumerate() {
            down.push(s);
            if i % 65_536 == 0 {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            // The reader goes with the decoder, and the download with its last reader.
            if i % 65_536 == 0 && (shared.error().is_some() || shared.is_cancelled()) {
                return;
            }
        }
        let (x, rate) = (down.out, down.rate);
        // Cut short by a skip: what was heard isn't the song.
        if shared.duration_ms > 0 && (x.len() as f32 / rate) < shared.duration_ms as f32 / 1000.0 - 5.0 {
            return;
        }
        let study = measure_song(&x, rate);
        log::debug!("beats: in {:?}, out {:?}, keys {:?} {:?}", study.head.grid, study.tail.grid, study.head.key.map(camelot), study.tail.key.map(camelot));
        shared.set_study(study);
        while !shared.is_complete() && shared.error().is_none() && !shared.is_cancelled() {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        drop(reader);
    });
}

/// How one song goes into the next, beat on beat.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    /// Where in the song playing the mix starts, on a bar.
    pub out_at: f32,
    /// Where in the next one it comes in, on a bar.
    pub in_at: f32,
    /// How long both play, in seconds.
    pub len: f32,
    /// How fast the next song plays meanwhile, to keep the same tempo.
    pub speed: f32,
    /// A bar of the song playing, in seconds.
    pub bar: f32,
    /// How well the two go together, 0 to 1.
    pub fit: f32,
    /// Beats the next song was moved on by, for its snare to fall on the other's.
    pub shift: u8,
}

impl Plan {
    /// The same when `after` seconds have already gone by: later by whole bars, and shorter.
    pub fn late(self, after: f32) -> Option<Self> {
        let bars = ((after - self.out_at) / self.bar).ceil().max(0.0);
        let len = self.len - bars * self.bar;
        (len > 1.9 * self.bar).then_some(Self { out_at: self.out_at + bars * self.bar, len, ..self })
    }
}

/// The furthest a song's speed may be bent: a DJ's pitch fader, about a semitone.
const BEND: f32 = 0.06;
/// Two songs are heard together no longer than this, in seconds.
const LONGEST: f32 = 19.0;

/// Where the music stops, which is before the file does: fade-outs and silence aren't
/// mixed over.
fn music_end(s: &Study, drop: f32) -> Option<f32> {
    let floor = typical(&s.tail)? - drop;
    Some((s.tail.from + s.tail.loud.iter().rposition(|l| *l > floor)? as f32 + 1.0).min(s.secs))
}

/// Which beats of the bar the snare is on rather than the kick, over the first 8 bars.
/// None where the drums don't tell.
fn backbeat(drums: &[[f32; 2]]) -> Option<[f32; 4]> {
    let bars = (drums.len() / 4).min(8);
    if bars < 2 {
        return None;
    }
    let mut v: [f32; 4] = std::array::from_fn(|j| (0..bars).map(|b| drums[b * 4 + j]).map(|[kick, snare]| snare - kick).sum::<f32>() / bars as f32);
    let mean = v.iter().sum::<f32>() / 4.0;
    v.iter_mut().for_each(|x| *x -= mean);
    let size = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    (size > 0.3).then(|| v.map(|x| x / size))
}

/// The bar the drums come in at, when a song starts without them.
fn drums_enter(drums: &[[f32; 2]]) -> Option<usize> {
    let bars: Vec<f32> = drums.chunks_exact(4).take(24).map(|b| b.iter().map(|h| h[0] + h[1]).sum::<f32>() / 8.0).collect();
    let mean = |x: &[f32]| x.iter().sum::<f32>() / x.len() as f32;
    (1..bars.len().saturating_sub(4)).find(|&n| {
        let full = mean(&bars[n..n + 4]);
        full > 0.3 && bars[n] > 0.7 * full && mean(&bars[..n]) < 0.45 * full
    })
}

/// The mix from `out` into `next`, not before `after` seconds of `out`. None when the two
/// don't go together on the beat.
pub fn plan(out: &Study, next: &Study, after: f32) -> Option<Plan> {
    let (a, b) = (out.tail.grid.filter(Grid::sure)?, next.head.grid.filter(Grid::sure)?);
    // Half or double time still falls on the beat.
    let (speed, times) = [1.0, 2.0, 0.5].into_iter().map(|k| (a.bpm / (b.bpm * k), k)).min_by(|x, y| (x.0 - 1.0).abs().total_cmp(&(y.0 - 1.0).abs()))?;
    if (speed - 1.0).abs() > BEND {
        return None;
    }
    let end = music_end(out, 9.0)?;
    let bar = 240.0 / a.bpm;
    let bar_at = |t: f32| a.bar + ((t - a.bar) / bar).floor() * bar;

    // The next song from where it gets going, rather than its silence or a long quiet start.
    let floor = typical(&next.head)? - 12.0;
    let going = next.head.loud.iter().position(|l| *l > floor)? as f32;
    // Bars as long as the other song's, whichever way each is counted.
    let next_bar = 240.0 / b.bpm / times;
    let mut in_at = b.bar + ((going - b.bar) / next_bar - 0.1).ceil().max(0.0) * next_bar;

    // Snare on snare. Where a bar starts is the least certain of what's measured, and a beat
    // off puts one song's snare on the other's kick.
    let enter = if times == 1.0 { drums_enter(next.head.drums_from(&b, in_at)) } else { None };
    let (mut shift, mut rhythm) = (0, None);
    if times == 1.0
        && let Some(x) = backbeat(out.tail.drums_from(&a, bar_at(end - 8.0 * bar + 0.05)))
        && let Some(y) = backbeat(next.head.drums_from(&b, in_at + enter.unwrap_or(0) as f32 * next_bar))
    {
        let same = |s: usize| (0..4).map(|j| x[j] * y[(j + s) % 4]).sum::<f32>();
        for s in 1..4 {
            if same(s) > same(shift) + if shift == 0 { 0.5 } else { 0.1 } {
                shift = s;
            }
        }
        rhythm = Some(same(shift));
        in_at += shift as f32 * b.beat();
    }

    // The better they go together, the longer they may be heard together.
    let fit = 1.0 - 0.3 * (speed - 1.0).abs() / BEND - 0.35 * (1.0 - keys(out.tail.key, next.head.key)) - rhythm.map_or(0.1, |r| 0.175 * (1.0 - r));
    let mut bars = if fit >= 0.7 { 8 } else if fit >= 0.5 { 4 } else { 2 };
    while bars > 2 && bars as f32 * bar > LONGEST {
        bars -= 2;
    }
    // Drums that come in during the mix do so where the bass changes over, in its middle;
    // anywhere else they'd burst into the other song.
    if let Some(n) = enter {
        if n > bars / 2 {
            in_at += (n - bars / 2) as f32 * next_bar;
        } else {
            bars = bars.min((2 * n).max(4));
        }
    }
    let len = bars as f32 * bar;
    if in_at > 45.0 || in_at + len * 2.0 > next.secs {
        return None;
    }
    Plan { out_at: bar_at(end - len + 0.05), in_at, len, speed, bar, fit, shift: shift as u8 }.late(after)
}

/// How two songs that can't be mixed on the beat follow each other: short, and without the
/// silence in between.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Blend {
    pub out_at: f32,
    pub in_at: f32,
    pub len: f32,
}

pub fn blend(out: &Study, next: &Study) -> Blend {
    // Two beats that don't meet are over quickly; calm songs may take a little longer.
    let sure = |p: &Part| p.grid.is_some_and(|g| g.sure());
    let len = if sure(&out.tail) && sure(&next.head) { 3.5 } else { 6.0 };
    let end = music_end(out, 6.0).unwrap_or(out.secs);
    let usual = typical(&next.head).unwrap_or(0.0);
    let from = |drop: f32| next.head.loud.iter().position(|l| *l > usual - drop).unwrap_or(0) as f32;
    // It has got going by the middle: one song's fade-out into the other's fade-in is a hole.
    let (heard, going) = (from(30.0), from(9.0));
    let in_at = if going <= 30.0 { heard.max((going - 0.4 * len).floor()) } else { heard };
    Blend { out_at: (end - len).max(0.0), in_at: if in_at <= 30.0 { in_at } else { 0.0 }, len }
}

/// How well two keys go together, 0 to 1, by the Camelot wheel.
fn keys(a: Option<u8>, b: Option<u8>) -> f32 {
    let (Some(a), Some(b)) = (a, b) else { return 0.3 };
    let ((a, am), (b, bm)) = (camelot(a), camelot(b));
    let hours = (a as i32 - b as i32).rem_euclid(12);
    match (hours.min(12 - hours), am == bm) {
        (0, true) => 1.0,
        (0, false) | (1, true) => 0.8,
        (1, false) | (2, true) => 0.4,
        _ => 0.0,
    }
}
/// What's kept of a song's start, to tell how well it would follow another.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Facts {
    pub bpm: Option<f32>,
    pub key: Option<u8>,
    pub loud: f32,
}

/// While it lives, this thread runs behind everything else on the PC (a game, above all).
struct Quiet;

impl Quiet {
    fn new() -> Self {
        #[cfg(windows)]
        unsafe {
            use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_LOWEST};
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST);
        }
        Self
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_NORMAL};
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_NORMAL);
        }
    }
}

/// Listen to a song's first 45 seconds. Blocks on the download.
pub fn facts(shared: std::sync::Arc<crate::stream::Shared>) -> Option<Facts> {
    let _quiet = Quiet::new();
    let d = crate::stream::decoder(shared, false).ok()?;
    let mut down = Down::new(rodio::Source::sample_rate(&d).get(), rodio::Source::channels(&d).get());
    let want = (down.rate * 45.0) as usize;
    for s in d {
        down.push(s);
        if down.out.len() >= want {
            break;
        }
    }
    let part = measure(&down.out, down.rate, 0.0);
    Some(Facts { bpm: part.grid.filter(Grid::sure).map(|g| g.bpm), key: part.key, loud: typical(&part)? })
}

/// How well a song would follow `out`, 0 to 1: the same tempo first, then a key that goes
/// with it, then a like energy.
pub fn fit(out: &Study, next: &Facts) -> f32 {
    let tempo = match (out.tail.grid.filter(Grid::sure), next.bpm) {
        (Some(a), Some(b)) => {
            let off = [1.0, 2.0, 0.5].into_iter().map(|k| (a.bpm / (b * k) - 1.0).abs()).fold(f32::MAX, f32::min);
            if off <= BEND { 1.0 - 0.4 * off / BEND } else { 0.25 * (1.0 - (off - BEND) / 0.3).max(0.0) }
        }
        _ => 0.2,
    };
    let key = keys(out.tail.key, next.key);
    let energy = typical(&out.tail).map_or(0.5, |l| (1.0 - (l - next.loud).abs() / 12.0).max(0.0));
    0.55 * tempo + 0.3 * key + 0.15 * energy
}

/// How loud a part mostly is.
fn typical(p: &Part) -> Option<f32> {
    let mut l = p.loud.clone();
    l.sort_by(f32::total_cmp);
    l.get(l.len() / 2).copied()
}

/// The key's place on the Camelot wheel, as DJs write it: "8B", "5A".
pub fn camelot(key: u8) -> (u8, char) {
    let root = (key % 12) as i32;
    // C major is 8B, A minor 8A; each fifth up is one further.
    let (root, letter) = if key < 12 { (root, 'B') } else { ((root + 3) % 12, 'A') };
    (((root * 7 + 7).rem_euclid(12) + 1) as u8, letter)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Kick on the bar and beats, hats between, a chord: `bpm`, first bar at `start`.
    fn song(bpm: f32, start: f32, secs: f32) -> Vec<f32> {
        let rate = RATE as f32;
        let beat = 60.0 / bpm;
        let mut seed = 1u32;
        (0..(secs * rate) as usize)
            .map(|i| {
                let t = i as f32 / rate - start;
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (seed >> 16) as f32 / 32768.0 - 1.0;
                let chord = [220.0, 261.63, 329.63].iter().map(|f| (TAU * f * t).sin()).sum::<f32>() * 0.04;
                if t < 0.0 {
                    return chord;
                }
                let (b, s) = ((t / beat) as u32, t % beat);
                let kick = (TAU * 55.0 * s).sin() * (-s * 18.0).exp() * if b % 4 == 0 { 0.9 } else { 0.5 };
                let half = (t + beat / 2.0) % beat;
                chord + kick + noise * (-half * 60.0).exp() * 0.12
            })
            .collect()
    }

    #[test]
    fn finds_tempo_and_bars() {
        for (bpm, start) in [(90.0, 0.4), (123.4, 1.3), (128.0, 0.77), (171.0, 0.2)] {
            let g = measure(&song(bpm, start, 60.0), RATE as f32, 30.0).grid.unwrap();
            let bar = 240.0 / bpm;
            let off = (g.bar - 30.0 - start + bar / 2.0).rem_euclid(bar) - bar / 2.0;
            // Fast songs may be felt at half time: the beats still meet.
            let g = Grid { bpm: if g.bpm < bpm * 0.6 { g.bpm * 2.0 } else { g.bpm }, ..g };
            assert!((g.bpm - bpm).abs() < 0.05, "{bpm}: {g:?}");
            assert!(off.abs() < 0.02, "{bpm}: off by {off} {g:?}");
            assert!(g.sure(), "{g:?}");
        }
    }

    #[test]
    fn no_beat_in_silence_or_a_held_chord() {
        assert!(measure(&vec![0.0; 400_000], RATE as f32, 0.0).grid.is_none());
        let held: Vec<f32> = (0..400_000).map(|i| (TAU * 220.0 * i as f32 / RATE as f32).sin() * 0.3).collect();
        assert!(!measure(&held, RATE as f32, 0.0).grid.is_some_and(|g| g.sure()));
    }

    #[test]
    fn keys_on_the_wheel() {
        assert_eq!(measure(&song(120.0, 0.0, 20.0), RATE as f32, 0.0).key, Some(21)); // A minor
        assert_eq!(camelot(0), (8, 'B'));
        assert_eq!(camelot(21), (8, 'A'));
        assert_eq!(camelot(7), (9, 'B'));
        assert_eq!(camelot(12), (5, 'A'));
    }

    fn song_study(bpm: f32, bar: f32, secs: f32) -> Study {
        let grid = Some(Grid { bpm, bar, drift: 0.0, clear: 2.0 });
        let part = |from: f32| Part { grid: grid.map(|g| Grid { bar: from + (g.bar - from).rem_euclid(240.0 / bpm), ..g }), key: Some(0), loud: vec![-12.0; 90], from, drums: Vec::new() };
        Study { head: part(0.0), tail: part(secs - 90.0), secs }
    }

    #[test]
    fn plans_whole_bars_at_one_tempo() {
        let (a, b) = (song_study(124.0, 0.5, 200.0), song_study(120.0, 0.3, 200.0));
        let p = plan(&a, &b, 0.0).unwrap();
        assert!((p.speed - 124.0 / 120.0).abs() < 1e-4);
        let bars = |t: f32, start: f32, bpm: f32| { let x = (t - start) / (240.0 / bpm); (x - x.round()).abs() };
        assert!(bars(p.out_at, 0.5, 124.0) < 0.01 && bars(p.in_at, 0.3, 120.0) < 0.01, "{p:?}");
        assert!(p.out_at + p.len <= 200.1 && p.len > 15.0);
        // Asked late, it starts on a later bar and is over in time.
        let late = plan(&a, &b, 190.0).unwrap();
        assert!(late.out_at >= 190.0 && late.out_at + late.len <= 200.1, "{late:?}");
        assert!(plan(&a, &b, 196.0).is_none());
        // Half time goes together, a clashing tempo doesn't.
        assert!((plan(&song_study(170.0, 0.0, 200.0), &song_study(86.0, 0.0, 200.0), 0.0).unwrap().speed - 170.0 / 172.0).abs() < 1e-4);
        assert!(plan(&a, &song_study(100.0, 0.0, 200.0), 0.0).is_none());
    }

    #[test]
    fn snare_falls_on_snare_and_drums_come_in_at_the_swap() {
        let (kick, snare) = ([1.0, 0.1], [0.1, 1.0]);
        let bar = [kick, snare, kick, snare];
        let (mut a, mut b) = (song_study(120.0, 0.0, 200.0), song_study(120.0, 0.0, 200.0));
        a.tail.drums = bar.repeat(40);
        b.head.drums = bar.repeat(40);
        let p = plan(&a, &b, 0.0).unwrap();
        assert_eq!((p.shift, p.in_at, p.len), (0, 0.0, 16.0));
        // Counted a beat off: it comes in a beat later.
        b.head.drums = [snare, kick, snare, kick].repeat(40);
        let p = plan(&a, &b, 0.0).unwrap();
        assert_eq!((p.shift, p.in_at), (1, 0.5));
        // Six bars without drums: two are left out, so they start with the fifth of eight.
        b.head.drums = [[0.0; 2]; 24].iter().chain(&bar.repeat(30)).copied().collect();
        let p = plan(&a, &b, 0.0).unwrap();
        assert_eq!((p.in_at, p.len), (4.0, 16.0));
        // Keys that clash are heard together for less long.
        b.head.key = Some(6);
        assert_eq!(plan(&a, &b, 0.0).unwrap().len, 8.0);
    }

    #[test]
    fn songs_that_dont_match_change_over_quickly() {
        let (mut a, mut b) = (song_study(124.0, 0.5, 200.0), song_study(100.0, 0.3, 200.0));
        // The last four seconds are silent, and so are the next one's first two.
        a.tail.loud[86..].fill(-90.0);
        b.head.loud[..2].fill(-90.0);
        assert_eq!(blend(&a, &b), Blend { out_at: 192.5, in_at: 2.0, len: 3.5 });
        // A fade-out and a slow start: neither is what's heard in the middle.
        for i in 0..20 {
            a.tail.loud[66 + i] = -12.0 - i as f32;
            b.head.loud[i] = -32.0 + i as f32;
        }
        let m = blend(&a, &b);
        assert!(m.out_at + m.len <= 183.0 && m.in_at + 0.5 * m.len >= 11.0, "{m:?}");
        b.head.grid = None;
        assert_eq!(blend(&a, &b).len, 6.0);
    }

    /// How far `b`'s hits lie from `a`'s, in ms (within half a beat), and how well they agree there.
    pub fn apart(a: &[f32], b: &[f32], rate: f32, beat: f32) -> (f32, f32) {
        let ((a, ab), (b, bb)) = (onsets(a, rate), onsets(b, rate));
        let sum = |x: Vec<f32>, y: Vec<f32>| x.iter().zip(&y).map(|(x, y)| x + 0.7 * y).collect::<Vec<_>>();
        let (a, b) = (sum(a, ab), sum(b, bb));
        let (ma, mb) = (a.iter().sum::<f32>() / a.len() as f32, b.iter().sum::<f32>() / b.len() as f32);
        let fps = rate / HOP as f32;
        let half = (beat * fps * 0.5) as i32;
        let n = a.len().min(b.len()) as i32;
        let r = |lag: i32| (0..n).filter(|i| (0..n).contains(&(i + lag))).map(|i| (a[i as usize] - ma) * (b[(i + lag) as usize] - mb)).sum::<f32>() / n as f32;
        let all: Vec<(f32, i32)> = (-half..=half).map(|l| (r(l), l)).collect();
        let best = all.iter().copied().max_by(|x, y| x.0.total_cmp(&y.0)).unwrap();
        (best.1 as f32 / fps * 1000.0, best.0)
    }


    #[test]
    fn prefers_the_song_that_goes_with_it() {
        let mut out = song_study(124.0, 0.0, 200.0);
        out.tail.key = Some(21); // 8A
        let f = |bpm: f32, key: u8| fit(&out, &Facts { bpm: Some(bpm), key: Some(key), loud: -12.0 });
        assert!(f(124.0, 21) > f(124.0, 0) && f(124.0, 0) > f(124.0, 6));
        assert!(f(126.0, 6) > f(95.0, 21), "tempo comes first");
        assert!(f(62.0, 21) > 0.95);
        assert!(f(95.0, 21) > fit(&out, &Facts { bpm: None, key: None, loud: -40.0 }));
    }

    /// Real songs against their published tempo; the start and the end must agree too.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn live_songs() {
        let dir = std::path::PathBuf::from(std::env::var("BEATS_DIR").unwrap());
        let api = std::sync::Arc::new(crate::ytmapi::Api::new(&dir));
        let http = reqwest::Client::new();
        let songs = std::fs::read_to_string(dir.join("songs.txt")).unwrap();
        let mut jobs = tokio::task::JoinSet::new();
        for line in songs.lines() {
            let f: Vec<String> = line.split('|').map(str::to_owned).collect();
            let (api, http, dir) = (api.clone(), http.clone(), dir.clone());
            jobs.spawn(async move {
                let path = dir.join(format!("{}.pcm", f[0]));
                if !path.exists() {
                    let vd = api.visitor_data(false).await.ok()?;
                    let s = match crate::innertube::audio_stream(&http, &f[0], &vd, false).await {
                        Ok(s) => s,
                        Err(e) => {
                            println!("{:18} {e:#}", f[2]);
                            return None;
                        }
                    };
                    let shared = crate::stream::Shared::new(s.size, s.duration_ms, s.loudness_db, crate::stream::Format::from_opus(s.opus), None, false);
                    crate::stream::download(http, s.url, crate::innertube::UA.to_owned(), shared.clone(), None, crate::stream::Ranging::Query).await;
                    let d = crate::stream::decoder(shared, false).ok()?;
                    let mut down = Down::new(rodio::Source::sample_rate(&d).get(), rodio::Source::channels(&d).get());
                    d.for_each(|s| down.push(s));
                    let mut raw = down.rate.to_le_bytes().to_vec();
                    down.out.iter().for_each(|s| raw.extend(s.to_le_bytes()));
                    std::fs::write(&path, raw).ok()?;
                }
                let raw: Vec<f32> = std::fs::read(&path).ok()?.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
                let (rate, x) = (raw[0], &raw[1..]);
                let t = std::time::Instant::now();
                let head = measure(&x[..x.len().min((rate * 90.0) as usize)], rate, 0.0);
                let took = t.elapsed();
                let start = x.len().saturating_sub((rate * 90.0) as usize);
                let tail = measure(&x[start..], rate, start as f32 / rate);
                let show = |p: &Part| p.grid.map_or("-".into(), |g| format!("{:7.2} drift {:4.0}ms clear {:.2} {}", g.bpm, g.drift * 1000.0, g.clear, if g.sure() { "ok" } else { "--" }));
                let k = |p: &Part| p.key.map_or("-".into(), |k| { let c = camelot(k); format!("{}{}", c.0, c.1) });
                println!("{:18} {:>5} | {} | {} | {:>3} {:>3} | {:?}", f[2], f[1], show(&head), show(&tail), k(&head), k(&tail), took);
                Some(())
            });
        }
        while jobs.join_next().await.is_some() {}
    }
}