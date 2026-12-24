//! Pictures for stations, made from the covers of the songs that shape them: their colours,
//! as much of each as the covers have, in one of a few styles. Plain arithmetic, run once in
//! the background; the result is kept on disk like any other cover (see `crate::images`).

use image::RgbImage;

/// The picture itself is this wide and high. Below it is a row of small ones.
pub const SIZE: u32 = 512;
/// A small one: the picture again, then each style in turn (for the menu).
const TILE: u32 = 96;
const GAP: u32 = 4;
/// Covers that count; more wouldn't be seen.
const COVERS: usize = 20;
const SCHEME: &str = "station-art:";

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    Silk,
    Horizon,
    PaperCut,
    Grooves,
}

impl Style {
    pub const ALL: [Style; 4] = [Style::Silk, Style::Horizon, Style::PaperCut, Style::Grooves];

    pub fn name(self) -> &'static str {
        match self {
            Style::Silk => "Silk",
            Style::Horizon => "Horizon",
            Style::PaperCut => "Paper cut",
            Style::Grooves => "Grooves",
        }
    }
}

/// Where a station's picture is to be had; `None` lets the covers' mood pick the style.
/// Whatever changes the picture is in here, so it doubles as its name in the caches.
pub fn uri(station: &str, style: Option<Style>, covers: &[&str]) -> String {
    let seed = station.bytes().fold(7u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32)) % 9973;
    let style = style.map_or(9, |s| s as usize);
    // The ending tells egui what it is.
    format!("{SCHEME}1/{style}/{seed}/{}#.jpg", covers[covers.len().saturating_sub(COVERS)..].join("|"))
}

pub fn is_uri(uri: &str) -> bool {
    uri.starts_with(SCHEME)
}

/// What [`uri`] was given: style, seed and covers.
pub fn parse(uri: &str) -> Option<(Option<Style>, i32, Vec<&str>)> {
    let mut parts = uri.strip_prefix(SCHEME)?.strip_suffix("#.jpg")?.splitn(4, '/').skip(1);
    let style = Style::ALL.get(parts.next()?.parse::<usize>().ok()?).copied();
    Some((style, parts.next()?.parse().ok()?, parts.next()?.split('|').filter(|u| !u.is_empty()).collect()))
}

/// Where the picture is within the image, 0 to 1.
pub fn whole() -> egui::Rect {
    part(0, 0, SIZE)
}

/// Where a small one is: of the picture as it is, or of a style.
pub fn small(style: Option<Style>) -> egui::Rect {
    part(style.map_or(0, |s| s as u32 + 1) * (TILE + GAP), SIZE + GAP, TILE)
}

fn part(x: u32, y: u32, size: u32) -> egui::Rect {
    let (w, h) = (SIZE as f32, (SIZE + GAP + TILE) as f32);
    // Half a pixel in, so nothing beside it shows at the rim.
    let at = |x: f32, y: f32| egui::pos2(x / w, y / h);
    egui::Rect::from_min_max(at(x as f32 + 0.5, y as f32 + 0.5), at((x + size) as f32 - 0.5, (y + size) as f32 - 0.5))
}

/// The whole image as a JPEG. None without a single cover.
pub fn make(covers: &[RgbImage], style: Option<Style>, seed: i32) -> Option<Vec<u8>> {
    let mood = Mood::of(covers, seed)?;
    let own = style.unwrap_or_else(|| mood.style());
    let mut out = RgbImage::new(SIZE, SIZE + GAP + TILE);
    mood.paint(own, SIZE, 2, &mut out, 0, 0);
    for (i, s) in std::iter::once(own).chain(Style::ALL).enumerate() {
        mood.paint(s, TILE, 3, &mut out, i as u32 * (TILE + GAP), SIZE + GAP);
    }
    let mut jpg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, 93).encode_image(&out).ok()?;
    Some(jpg)
}

// -------------------------------------------------------------------- colour

/// A colour in Oklab, where mixing two gives what one would expect.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Lab {
    l: f32,
    a: f32,
    b: f32,
}

impl Lab {
    pub(crate) fn of(p: &image::Rgb<u8>) -> Self {
        let [r, g, b] = p.0.map(|c| {
            let c = c as f32 / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        });
        let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
        Self { l: 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s, a: 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s, b: 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s }
    }

    /// Linear red, green and blue.
    fn rgb(self) -> [f32; 3] {
        let l = (self.l + 0.396_337_78 * self.a + 0.215_803_76 * self.b).powi(3);
        let m = (self.l - 0.105_561_346 * self.a - 0.063_854_17 * self.b).powi(3);
        let s = (self.l - 0.089_484_18 * self.a - 1.291_485_5 * self.b).powi(3);
        [4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s, -1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s, -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s]
    }

    /// As stored in an image.
    pub(crate) fn srgb(self) -> [u8; 3] {
        self.rgb().map(|c| gamma(c.clamp(0.0, 1.0)))
    }

    pub(crate) fn chroma(self) -> f32 {
        self.a.hypot(self.b)
    }

    fn mix(self, to: Self, t: f32) -> Self {
        let f = |a: f32, b: f32| a + (b - a) * t;
        Self { l: f(self.l, to.l), a: f(self.a, to.a), b: f(self.b, to.b) }
    }

    fn scale(self, k: f32) -> Self {
        Self { l: self.l * k, a: self.a * k, b: self.b * k }
    }

    pub(crate) fn tinted(self, k: f32) -> Self {
        Self { l: self.l, a: self.a * k, b: self.b * k }
    }

    fn lighter(self, by: f32) -> Self {
        Self { l: self.l + by, ..self }
    }

    /// How different two look, hue before lightness.
    fn apart(self, o: Self) -> f32 {
        ((self.l - o.l) * 0.6).powi(2) + (self.a - o.a).powi(2) + (self.b - o.b).powi(2)
    }
}

fn gamma(c: f32) -> u8 {
    (if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 } * 255.0 + 0.5) as u8
}

fn mean(of: impl Iterator<Item = Lab>) -> Option<Lab> {
    let (sum, n) = of.fold((Lab::default(), 0.0), |(s, n), c| (Lab { l: s.l + c.l, a: s.a + c.a, b: s.b + c.b }, n + 1.0));
    (n > 0.0).then(|| sum.scale(1.0 / n))
}

fn nearest(c: Lab, of: &[Lab]) -> usize {
    (0..of.len()).min_by(|a, b| c.apart(of[*a]).total_cmp(&c.apart(of[*b]))).unwrap_or(0)
}

// --------------------------------------------------------------------- noise

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn hash(x: i32, y: i32, seed: i32) -> f32 {
    let h = x.wrapping_mul(374_761_393).wrapping_add(y.wrapping_mul(668_265_263)).wrapping_add(seed.wrapping_mul(974_711)) as u32;
    let h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    ((h ^ (h >> 16)) as f64 / u32::MAX as f64) as f32
}

pub(crate) fn noise1(x: f32, y: f32, seed: i32) -> f32 {
    let (i, j) = (x.floor(), y.floor());
    let ease = |t: f32| t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
    let (u, v, i, j) = (ease(x - i), ease(y - j), i as i32, j as i32);
    let row = |j| hash(i, j, seed) * (1.0 - u) + hash(i + 1, j, seed) * u;
    row(j) * (1.0 - v) + row(j + 1) * v
}

fn noise(mut x: f32, mut y: f32, seed: i32, octaves: i32) -> f32 {
    let (mut a, mut sum, mut all) = (0.5, 0.0, 0.0);
    for i in 0..octaves {
        sum += a * noise1(x, y, seed + i * 17);
        all += a;
        a *= 0.5;
        (x, y) = (x * 1.6 + y * 1.2, y * 1.6 - x * 1.2);
    }
    sum / all
}

// ---------------------------------------------------------------------- mood

const STEPS: usize = 32;

/// What the covers look like together.
struct Mood {
    /// Five colours, dark to light.
    pal: [Lab; 5],
    /// How much of the picture each has: where its middle is, and where it ends.
    mid: [f32; 5],
    end: [f32; 5],
    /// Each song's own colour, and its cover, tiny.
    songs: Vec<(Lab, Vec<Lab>)>,
    /// Lightness, and how restless the covers are.
    light: f32,
    busy: f32,
    /// How far apart the songs' colours are.
    variety: f32,
    seed: i32,
    /// What share of the picture lies below a height, for silk and for paper.
    silk_share: [f32; STEPS + 1],
    cut_share: [f32; STEPS + 1],
}

/// A cover's middle, `n` by `n`.
fn shrunk(img: &RgbImage, n: u32) -> Vec<Lab> {
    let (w, h) = img.dimensions();
    let uv = crate::model::Thumb { url: String::new(), width: w, height: h }.square_uv();
    let side = (uv.width() * w as f32).min(uv.height() * h as f32) * 0.94;
    let at = |whole: u32| ((whole as f32 - side) / 2.0).max(0.0) as u32;
    let cut = image::imageops::crop_imm(img, at(w), at(h), (side as u32).max(1), (side as u32).max(1)).to_image();
    image::imageops::resize(&cut, n, n, image::imageops::FilterType::Triangle).pixels().map(Lab::of).collect()
}

impl Mood {
    fn of(covers: &[RgbImage], seed: i32) -> Option<Self> {
        const N: usize = 48;
        const K: usize = 6;
        let mut found: Vec<(Lab, f32)> = Vec::new();
        let (mut songs, mut all) = (Vec::new(), Vec::new());
        let (mut light, mut busy) = (0.0, 0.0);
        for img in covers {
            let px = shrunk(img, N as u32);
            let mut order = px.clone();
            order.sort_by(|a, b| a.l.total_cmp(&b.l));
            let mut c: [Lab; K] = std::array::from_fn(|i| order[(2 * i + 1) * px.len() / (2 * K)]);
            let mut count = [0.0f32; K];
            for _ in 0..12 {
                let near: Vec<usize> = px.iter().map(|p| nearest(*p, &c)).collect();
                for (i, c) in c.iter_mut().enumerate() {
                    count[i] = near.iter().filter(|n| **n == i).count() as f32;
                    *c = mean(px.iter().zip(&near).filter(|(_, n)| **n == i).map(|(p, _)| *p)).unwrap_or(*c);
                }
            }
            // A vivid colour says more than a dull one with more room.
            let score: [f32; K] = std::array::from_fn(|i| (count[i] / px.len() as f32).sqrt() * (c[i].chroma() + 0.02) * smooth(0.12, 0.4, c[i].l + 0.05));
            let top = (0..K).max_by(|a, b| score[*a].total_cmp(&score[*b])).unwrap_or(0);
            songs.push((c[top], shrunk(img, 9)));
            found.extend(c.into_iter().zip(score));
            light += px.iter().map(|p| p.l).sum::<f32>() / px.len() as f32;
            let steps: f32 = (0..px.len() - N).filter(|i| i % N < N - 1).map(|i| (px[i].l - px[i + 1].l).abs() + (px[i].l - px[i + N].l).abs()).sum();
            busy += steps / px.len() as f32;
            all.extend(px.into_iter().step_by(3));
        }
        let n = covers.len() as f32;
        (light, busy) = (light / n, busy / n);
        // The one that stands out most, then those that do and are unlike the ones there are.
        let best = |by: &dyn Fn(&(Lab, f32)) -> f32| found.iter().max_by(|a, b| by(a).total_cmp(&by(b))).map(|f| f.0);
        let mut pick = vec![best(&|f| f.1)?];
        while pick.len() < 5 {
            pick.push(best(&|f| f.1 * pick.iter().map(|p| p.apart(f.0)).fold(f32::MAX, f32::min).sqrt())?);
        }
        pick.sort_by(|a, b| a.l.total_cmp(&b.l));
        let lift = (light - 0.4) * 0.25;
        // Spread from dark to light, so shapes show whatever the covers.
        let pal = std::array::from_fn(|i| {
            let l = [0.20, 0.36, 0.52, 0.68, 0.86][i] + lift * if i == 0 { 0.3 } else { 1.0 };
            let c = pick[i].chroma();
            let vivid = (c * 1.12).min(0.17) * [0.7, 1.0, 1.0, 1.0, 0.55][i];
            Lab { l: l * 0.75 + pick[i].l * 0.25, ..pick[i].tinted(if c > 0.001 { vivid / c } else { 0.0 }) }
        });
        // As much of each as in the covers, within reason.
        let mut share = [0.0f32; 5];
        for p in &all {
            share[nearest(*p, &pick)] += (p.chroma() + 0.01).sqrt();
        }
        let total: f32 = share.iter().sum();
        let share = share.map(|s| (s / total).clamp(0.09, 0.34));
        let total: f32 = share.iter().sum();
        let (mut mid, mut end, mut at) = ([0.0; 5], [0.0; 5], 0.0);
        for i in 0..5 {
            mid[i] = at + share[i] / total / 2.0;
            at += share[i] / total;
            end[i] = at;
        }
        let pairs: Vec<f32> = songs.iter().enumerate().flat_map(|(i, a)| songs[..i].iter().map(|b| a.0.apart(b.0).sqrt())).collect();
        let variety = pairs.iter().sum::<f32>() / pairs.len().max(1) as f32;
        let mut mood = Self { pal, mid, end, songs, light, busy, variety, seed, silk_share: [0.0; STEPS + 1], cut_share: [0.0; STEPS + 1] };
        mood.silk_share = shares(|x, y| mood.silk_height(x, y));
        mood.cut_share = shares(|x, y| mood.cut_height(x, y));
        Some(mood)
    }

    /// The style that suits the covers. Silk, unless they clearly ask for another; a horizon
    /// is a picture of something, so that's only ever picked by hand.
    fn style(&self) -> Style {
        if self.songs.len() >= 5 && self.variety > 0.17 {
            // Many songs of many colours: a ring for each.
            Style::Grooves
        } else if self.busy > 0.11 {
            Style::PaperCut
        } else {
            Style::Silk
        }
    }

    fn paint(&self, style: Style, size: u32, sub: u32, out: &mut RgbImage, left: u32, top: u32) {
        let n = (sub * sub) as f32;
        for j in 0..size {
            for i in 0..size {
                let to = |p: u32, s: u32| (p as f32 + (s as f32 + 0.5) / sub as f32) / size as f32 * 2.0 - 1.0;
                // It's shown round: the corners needn't be painted.
                if to(i, 0).hypot(to(j, 0)) > 1.03 {
                    continue;
                }
                // A little grain keeps the soft parts from banding.
                let grain = (hash(i as i32, j as i32, 77) - 0.5) * 0.012;
                let mut sum = [0.0f32; 3];
                for s in 0..sub * sub {
                    let (x, y) = (to(i, s % sub), to(j, s / sub));
                    let c = match style {
                        Style::Silk => self.silk(x, y),
                        Style::Horizon => self.horizon(x, y),
                        Style::PaperCut => self.paper_cut(x, y),
                        Style::Grooves => self.grooves(x, y),
                    };
                    for (sum, c) in sum.iter_mut().zip(c.lighter(grain).rgb()) {
                        *sum += c.clamp(0.0, 1.0) / n;
                    }
                }
                out.put_pixel(left + i, top + j, image::Rgb(sum.map(gamma)));
            }
        }
    }

    // ------------------------------------------------------------------ silk

    fn silk_height(&self, x: f32, y: f32) -> f32 {
        let (k, s) = (0.75 + 3.0 * self.busy, self.seed);
        let (sin, cos) = (std::f32::consts::TAU * hash(1, 1, s)).sin_cos();
        let (u, v) = (cos * x + sin * y, cos * y - sin * x);
        let a = noise(u * 0.8 * k + 3.0, v * 0.8 * k, s, 1);
        let b = noise(u * 0.7 * k + 9.0, v * 0.9 * k + 5.0, s + 5, 1);
        noise(u * 0.5 * k + 1.5 * a, v * 1.1 * k + 1.8 * b, s + 9, 1)
    }

    /// Cloth: it flows from colour to colour, and light catches its folds.
    fn silk(&self, x: f32, y: f32) -> Lab {
        const E: f32 = 0.008;
        let fold = |x: f32, y: f32| {
            let h = self.silk_height(x, y);
            let a = noise(x * 0.9 + 2.0, y * 0.9 + 8.0, self.seed + 21, 1);
            (h, h * 0.9 + 0.055 * (26.0 * h + 5.0 * a).sin() + 0.02 * (51.0 * h + 9.0 * a + 1.0).sin())
        };
        let (h, f) = fold(x, y);
        let (dx, dy) = ((fold(x + E, y).1 - f) / E, (fold(x, y + E).1 - f) / E);
        let lit = (-dx * 0.6 - dy * 0.8) * 1.26 / (1.0 + 1.6 * (dx * dx + dy * dy)).sqrt();
        let (up, down) = (lit.max(0.0), (-lit).max(0.0));
        let t = share(&self.silk_share, h);
        let c = match self.mid.iter().position(|m| t <= *m) {
            Some(0) => self.pal[0],
            Some(i) => self.pal[i - 1].mix(self.pal[i], smooth(self.mid[i - 1], self.mid[i], t)),
            None => self.pal[4],
        };
        Lab { l: c.l * (1.0 + 0.16 * up - 0.42 * down) + 0.16 * up * up, ..c.tinted(1.0 - 0.25 * up * up) }
    }

    // --------------------------------------------------------------- horizon

    /// A place: mountains at night for dark covers, the sea for light ones, else a sunset.
    fn horizon(&self, x: f32, y: f32) -> Lab {
        let (p, s) = (&self.pal, self.seed);
        let sx = 0.34 - 0.68 * hash(3, 5, s);
        let t = (y + 1.0) / 2.0;
        let night = self.light < 0.38;
        let sea = self.light > 0.5;
        let mut c;
        if night {
            c = p[0].scale(0.8).mix(p[1], smooth(-0.02, 0.42, t)).mix(p[2], smooth(0.3, 0.62, t)).mix(p[3], 0.5 * smooth(0.48, 0.66, t));
            let d = (x - sx).hypot(y + 0.42);
            c = c.mix(p[4], 0.22 * (-d * d * 9.0).exp());
            let (gx, gy) = (((x + 1.0) * 9.0).floor() as i32, ((y + 1.0) * 9.0).floor() as i32);
            if hash(gx, gy, s + 60) > 0.72 && y < 0.0 {
                let at = |g: i32, salt| (g as f32 + 0.2 + 0.6 * hash(gx, gy, salt)) / 9.0 - 1.0;
                let r = 0.004 + 0.005 * hash(gx, gy, 63);
                let q = (x - at(gx, 61)).hypot(y - at(gy, 62));
                c = c.mix(p[4], 0.8 * (1.0 - smooth(r, r + 0.004, q)) * smooth(0.3, 0.4, d) * (1.0 - smooth(-0.4, 0.05, y)));
            }
            let bite = (x - sx - 0.085).hypot(y + 0.47);
            c = c.mix(p[4].lighter(0.05), (1.0 - smooth(0.187, 0.193, d)) * smooth(0.165, 0.171, bite));
        } else {
            let (sy, r) = if sea { (-0.12, 0.34) } else { (-0.2, 0.3) };
            let d = (x - sx).hypot(y - sy);
            c = p[1].mix(p[3], smooth(0.0, 0.62, t)).mix(p[4], 0.45 * smooth(0.35, 0.62, t)).mix(p[4], 0.35 * (-d * d * 5.0).exp());
            c = p[4].lighter(0.05).mix(c, smooth(r, r + 0.006, d));
        }
        if sea {
            const Z: f32 = 0.1;
            let hill = Z - 0.48 * (noise(x * 0.9 + 4.0, 2.2, s + 3, 2) - 0.42).max(0.0);
            c = c.mix(p[2].mix(p[3], 0.45), smooth(hill, hill + 0.006, y));
            if y > Z {
                let q = (y - Z) / (1.0 - Z);
                let w = p[3].mix(p[2], smooth(0.0, 0.3, q)).mix(p[1], smooth(0.25, 0.95, q)).mix(p[0], 0.45 * smooth(0.6, 1.0, q));
                // The sun on the waves, in strokes that grow apart towards the shore.
                let z = q.powf(0.55) * 11.0;
                let (band, f) = (z as i32, z.fract());
                let wide = 0.30 * (1.0 - 0.35 * q) * (0.45 + 0.8 * hash(band, 2, s));
                let mid = sx + (hash(band, 3, s) - 0.5) * 0.16;
                let off = (x - mid).abs() + 0.05 * ((f - 0.3).abs() / 0.3).powi(4);
                let thick = 0.62 - 0.3 * q;
                let on = (1.0 - smooth(wide, wide + 0.01, off)) * (1.0 - smooth(thick - 0.04, thick, f));
                c = c.mix(w.mix(p[4].lighter(0.03), on * (1.0 - 0.35 * q)), smooth(Z, Z + 0.005, y));
            }
            return c;
        }
        let rough = 1 + (smooth(0.05, 0.12, self.busy) * 4.0).round() as i32;
        for i in i32::from(night)..5 {
            let (n, q) = (i as f32, i as f32 / 4.0);
            let r = noise(x * (0.9 + 0.35 * n) + n * 7.3, n * 3.1, s + 31 * i, rough);
            let ridge = -0.02 + 0.2 * n - (r - 0.5) * (0.75 - 0.06 * n);
            let (front, haze) = if night { (p[2].mix(p[1], 0.35).mix(p[0].scale(0.55), smooth(0.15, 1.0, q)), p[2]) } else { (p[3].mix(p[2], (q * 2.0).min(1.0)).mix(p[0], smooth(0.3, 1.0, q)), p[4]) };
            let near = front.lighter(-0.03 * n).mix(haze, 0.32 * (1.0 - q) * smooth(0.0, 0.5, y - ridge));
            c = c.mix(near, smooth(ridge - 0.004, ridge + 0.004, y));
        }
        c
    }

    // ------------------------------------------------------------- paper cut

    fn cut_height(&self, x: f32, y: f32) -> f32 {
        let k = 0.85 + 2.2 * self.busy;
        let bumps = |k: f32, salt| noise(x * k + 4.0, y * k + 1.0, self.seed + salt, 1) - 0.5;
        -0.78 * (x - 0.12).hypot(y + 0.1) - bumps(k, 2) * 0.75 - bumps(2.1 * k, 8) * 0.16
    }

    /// Sheets of paper with holes cut in them, one below the other.
    fn paper_cut(&self, x: f32, y: f32) -> Lab {
        let at = |x: f32, y: f32| share(&self.cut_share, self.cut_height(x, y));
        let t = at(x, y);
        let i = self.end[..4].iter().position(|e| t < *e).unwrap_or(4);
        let mut c = self.pal[i];
        if i > 0 {
            // The shadow of the sheet above.
            let edge = self.end[i - 1];
            let dark = (1..=14).map(|j| 1.0 - smooth(edge - 0.006, edge + 0.006, at(x - 0.006 * j as f32, y - 0.010 * j as f32))).sum::<f32>() / 14.0;
            c.l *= 1.0 - 0.46 * dark.powf(0.75);
        }
        if i < 4 {
            let edge = self.end[i];
            if at(x - 0.006, y - 0.0102) >= edge {
                c.l += 0.06;
            } else if at(x + 0.006, y + 0.0102) >= edge {
                c.l -= 0.02;
            }
        }
        c.lighter(0.012 * (noise(x * 40.0, y * 40.0, 5, 2) - 0.5))
    }

    // --------------------------------------------------------------- grooves

    /// A ring for every song, in its cover's colours, the first ones innermost.
    fn grooves(&self, x: f32, y: f32) -> Lab {
        const HUB: f32 = 0.17;
        let (r, angle) = (x.hypot(y), y.atan2(x));
        if r < HUB {
            return self.pal[0];
        }
        let (n, s) = (self.songs.len(), self.seed);
        let rings = n.max(5);
        let wide = |i: usize| 0.55 + hash(i as i32, 4, s);
        let total: f32 = (0..rings).map(wide).sum();
        let (mut from, mut i) = (HUB, 0);
        let mut w = wide(0) / total * (1.0 - HUB);
        while r >= from + w && i + 1 < rings {
            from += w;
            i += 1;
            w = wide(i) / total * (1.0 - HUB);
        }
        let (own, tiny) = &self.songs[i % n];
        let (sin, cos) = (angle + 6.0 * hash(i as i32, 1, s)).sin_cos();
        let reach = 0.16 + 0.1 * hash(i as i32, 2, s);
        let c = tap(tiny, 0.5 + reach * cos, 0.5 + reach * sin).mix(*own, 0.5);
        let ch = c.chroma();
        let c = c.tinted(if ch > 0.012 { (ch * 1.35).min(0.16) / ch } else { 1.0 });
        let l = 0.2 + 0.6 * smooth(0.05, 0.95, c.l);
        Lab { l: l * (1.0 - 0.22 * (1.0 - smooth(0.0, 0.14, (r - from) / w))), ..c }
    }
}

/// A 9 by 9 picture at a point between its pixels.
fn tap(px: &[Lab], u: f32, v: f32) -> Lab {
    let (u, v) = ((u * 8.0).clamp(0.0, 7.999), (v * 8.0).clamp(0.0, 7.999));
    let i = v as usize * 9 + u as usize;
    let (a, b) = (smooth(0.0, 1.0, u.fract()), smooth(0.0, 1.0, v.fract()));
    px[i].mix(px[i + 1], a).mix(px[i + 9].mix(px[i + 10], a), b)
}

/// Heights within the disc that split it into [`STEPS`] parts of the same size.
fn shares(height: impl Fn(f32, f32) -> f32) -> [f32; STEPS + 1] {
    let at = |i: usize| (i as f32 + 0.5) / 24.0 - 1.0;
    let mut all: Vec<f32> = (0..48 * 48).map(|i| (at(i % 48), at(i / 48))).filter(|(x, y)| x.hypot(*y) <= 1.0).map(|(x, y)| height(x, y)).collect();
    all.sort_by(f32::total_cmp);
    std::array::from_fn(|i| all[i * (all.len() - 1) / STEPS])
}

/// How much of the disc is lower than `h`.
fn share(of: &[f32; STEPS + 1], h: f32) -> f32 {
    match of.iter().position(|q| h <= *q) {
        Some(0) => 0.0,
        Some(i) => (i as f32 - 1.0 + (h - of[i - 1]) / (of[i] - of[i - 1]).max(1e-9)) / STEPS as f32,
        None => 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(rgb: [u8; 3]) -> RgbImage {
        RgbImage::from_pixel(60, 60, image::Rgb(rgb))
    }

    fn rows(rgb: [u8; 3]) -> RgbImage {
        RgbImage::from_fn(60, 60, |x, y| image::Rgb(rgb.map(|c| (c as u32 * (30 + y + x) / 150) as u8)))
    }

    #[test]
    fn a_picture_says_where_it_comes_from() {
        let covers = ["https://a.com/x=w120-h120", "https://b.com/i.jpg?a=1/2"];
        let u = uri("radio:1", Some(Style::Grooves), &covers);
        let (style, seed, got) = parse(&u).unwrap();
        assert_eq!((style, got), (Some(Style::Grooves), covers.to_vec()));
        assert_ne!(seed, parse(&uri("radio:2", None, &covers)).unwrap().1);
        assert_eq!(parse(&uri("radio:2", None, &covers)).unwrap().0, None);
        assert!(is_uri(&u) && !is_uri(covers[0]));
        // Its size is fixed, whatever its covers' address says.
        assert_eq!(crate::model::sized(&uri("r", None, &["https://yt3.googleusercontent.com/x=w120-h120"]), 544), uri("r", None, &["https://yt3.googleusercontent.com/x=w120-h120"]));
    }

    #[test]
    fn every_kind_of_cover_makes_a_picture() {
        assert!(make(&[], None, 1).is_none());
        for covers in [vec![flat([0; 3])], vec![flat([255; 3])], vec![rows([200, 40, 30]), flat([20, 40, 120])], vec![RgbImage::new(1, 1)], vec![RgbImage::new(480, 360), RgbImage::new(320, 180)]] {
            for style in Style::ALL {
                let mood = Mood::of(&covers, 3).unwrap();
                assert!(mood.pal.iter().all(|c| c.l.is_finite() && c.a.is_finite()) && mood.pal.windows(2).all(|w| w[0].l < w[1].l), "{:?}", mood.pal);
                let mut out = RgbImage::new(24, 24);
                mood.paint(style, 24, 1, &mut out, 0, 0);
                assert!(out.pixels().any(|p| p.0 != [0; 3]), "{style:?}");
            }
        }
    }

    #[test]
    fn it_has_the_covers_colours() {
        let mood = Mood::of(&[rows([220, 30, 20]), rows([240, 60, 30])], 5).unwrap();
        for style in Style::ALL {
            let mut out = RgbImage::new(40, 40);
            mood.paint(style, 40, 1, &mut out, 0, 0);
            let sum = out.pixels().fold([0u32; 3], |s, p| std::array::from_fn(|i| s[i] + p.0[i] as u32));
            assert!(sum[0] > sum[1] * 3 / 2 && sum[0] > sum[2] * 3 / 2, "{style:?} {sum:?}");
        }
    }

    #[test]
    fn the_covers_pick_the_style() {
        let style = |covers: &[RgbImage]| Mood::of(covers, 1).unwrap().style();
        assert_eq!(style(&[rows([200, 60, 40])]), Style::Silk);
        assert_eq!(style(&[flat([190, 220, 240])]), Style::Silk);
        let loud = RgbImage::from_fn(96, 96, |x, y| image::Rgb(if (x / 6 + y / 6) % 2 == 0 { [230, 60, 20] } else { [20, 10, 60] }));
        assert_eq!(style(&[loud]), Style::PaperCut);
        assert_eq!(style(&[rows([255, 0, 0]), rows([0, 255, 0]), rows([0, 0, 255]), rows([255, 220, 0]), rows([255, 0, 255])]), Style::Grooves);
    }

    /// `SLEEVES=<folder>`: a folder of covers per station, painted to `<folder>/<name>.jpg`.
    #[test]
    #[ignore = "needs covers"]
    fn paint_folders() {
        let root = std::path::PathBuf::from(std::env::var("SLEEVES").unwrap());
        for dir in std::fs::read_dir(&root).unwrap().flatten().filter(|d| d.path().is_dir()) {
            let mut files: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().map(|f| f.path()).collect();
            files.sort();
            let covers: Vec<RgbImage> = files.iter().map(|f| image::load_from_memory(&std::fs::read(f).unwrap()).unwrap().to_rgb8()).collect();
            let name = dir.file_name().into_string().unwrap();
            let t = std::time::Instant::now();
            let jpg = make(&covers, None, 11).unwrap();
            let took = t.elapsed().as_millis();
            let m = Mood::of(&covers, 11).unwrap();
            println!("{name}: {:?} light {:.2} busy {:.3} variety {:.3}, {took} ms, {} KB", m.style(), m.light, m.busy, m.variety, jpg.len() / 1024);
            std::fs::write(root.join(format!("{name}.jpg")), jpg).unwrap();
        }
    }
}
