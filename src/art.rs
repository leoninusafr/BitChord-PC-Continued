//! Album-art processing for the animated background and accent colours.
//!
//! Follows Kawarp's pipeline (MIT, Better Lyrics, used by better-lyrics-shaders):
//! tint the dark areas, then blur heavily. Kawarp does this on the GPU every frame;
//! here it runs once per track on a 64×64 image, so the per-frame shader is cheap.

use egui::Color32;

use crate::sleeve::Lab;

pub const SIZE: u32 = 64;

#[derive(Clone)]
pub struct Art {
    /// SIZE×SIZE RGBA, already tinted and blurred.
    pub rgba: Vec<u8>,
    /// The same, blurred less: for backgrounds that stir it themselves (see `crate::water`).
    pub fine: Vec<u8>,
    /// Most vivid colour, lifted for use on dark backgrounds (progress bar, highlights).
    pub accent: Color32,
}

pub fn process(bytes: &[u8]) -> anyhow::Result<Art> {
    let img = image::load_from_memory(bytes)?.to_rgb8();
    let small = image::imageops::resize(&img, SIZE, SIZE, image::imageops::FilterType::Triangle);

    let accent = palette(&small);
    let mut px: Vec<[f32; 3]> = small.pixels().map(|p| [p[0] as f32, p[1] as f32, p[2] as f32]).collect();

    // Kawarp's tint pass: pull near-black regions toward the accent so dark covers
    // still produce a coloured backdrop instead of a black one.
    let tint = [accent.r() as f32, accent.g() as f32, accent.b() as f32];
    for p in &mut px {
        let luma = (0.299 * p[0] + 0.587 * p[1] + 0.114 * p[2]) / 255.0;
        let dark = 1.0 - smoothstep(0.0, 0.5, luma);
        for c in 0..3 {
            p[c] += (tint[c] - p[c]) * dark * 0.45;
        }
    }
    // Three box-blur passes approximate a wide Gaussian (Kawarp runs 8 Kawase passes).
    let blurred = |r: usize| {
        let mut px = px.clone();
        for _ in 0..3 {
            px = box_blur(&px, SIZE as usize, r);
        }
        px.iter().flat_map(|p| [p[0] as u8, p[1] as u8, p[2] as u8, 255]).collect()
    };
    Ok(Art { rgba: blurred(6), fine: blurred(2), accent })
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn box_blur(src: &[[f32; 3]], n: usize, r: usize) -> Vec<[f32; 3]> {
    let pass = |src: &[[f32; 3]], horizontal: bool| -> Vec<[f32; 3]> {
        let mut out = vec![[0.0; 3]; src.len()];
        for y in 0..n {
            for x in 0..n {
                let mut acc = [0.0; 3];
                for k in 0..=2 * r {
                    let o = k as isize - r as isize;
                    let (sx, sy) = if horizontal {
                        ((x as isize + o).clamp(0, n as isize - 1) as usize, y)
                    } else {
                        (x, (y as isize + o).clamp(0, n as isize - 1) as usize)
                    };
                    let p = src[sy * n + sx];
                    for c in 0..3 {
                        acc[c] += p[c];
                    }
                }
                let d = (2 * r + 1) as f32;
                out[y * n + x] = [acc[0] / d, acc[1] / d, acc[2] / d];
            }
        }
        out
    };
    pass(&pass(src, true), false)
}

/// The dominant vivid colour, using hue-bucketed voting so greyscale/B&W covers
/// never latch onto a single stray JPEG noise pixel and turn pink.
fn palette(img: &image::RgbImage) -> Color32 {
    const BUCKETS: usize = 24;
    let mut weight = [0.0f32; BUCKETS];
    let mut sum_rgb = [[0.0f32; 3]; BUCKETS];
    let mut total_chroma = 0.0f32;
    // Pixels with light in them: on a cover that's mostly black, the rest have no say.
    let mut lit = 0.0f32;

    for p in img.pixels() {
        let r = p[0] as f32 / 255.0;
        let g = p[1] as f32 / 255.0;
        let b = p[2] as f32 / 255.0;
        let max = r.max(g).max(b);
        if max > 0.18 {
            lit += 1.0;
        }
        let min = r.min(g).min(b);
        let delta = max - min;
        let sat = if max > 0.0 { delta / max } else { 0.0 };

        // Ignore very dark or near-grey pixels when voting for chromatic hue.
        if sat < 0.22 || max < 0.18 || delta < 0.06 {
            continue;
        }
        let hue = if (max - r).abs() < 1e-6 {
            ((g - b) / delta).rem_euclid(6.0)
        } else if (max - g).abs() < 1e-6 {
            (b - r) / delta + 2.0
        } else {
            (r - g) / delta + 4.0
        };
        let bucket = ((hue / 6.0) * BUCKETS as f32).floor() as usize % BUCKETS;
        let w = sat * sat * max;
        weight[bucket] += w;
        sum_rgb[bucket][0] += r * w;
        sum_rgb[bucket][1] += g * w;
        sum_rgb[bucket][2] += b * w;
        total_chroma += w;
    }

    // Less than ~2.5% weighted chromatic presence -> true greyscale / B&W cover.
    if total_chroma <= (lit * 0.025).max(1.0) {
        return Color32::from_rgb(218, 222, 232);
    }

    // What stands out, not just what covers the most: a vivid colour beats a duller one
    // with more room, unless it's only a speck.
    let score = |b: usize| {
        let share = weight[b] / total_chroma;
        if share < 0.06 {
            return share * 0.01;
        }
        let c = sum_rgb[b].map(|v| v / weight[b]);
        share.powf(0.7) * (c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]))
    };
    let best = (0..BUCKETS).max_by(|&a, &b| score(a).total_cmp(&score(b))).unwrap_or(0);
    let bw = weight[best].max(1e-5);
    lift([
        (sum_rgb[best][0] / bw) * 255.0,
        (sum_rgb[best][1] / bw) * 255.0,
        (sum_rgb[best][2] / bw) * 255.0,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cover(at: impl Fn(u32, u32) -> [u8; 3]) -> Color32 {
        palette(&image::RgbImage::from_fn(SIZE, SIZE, |x, y| image::Rgb(at(x, y))))
    }

    #[test]
    fn a_vivid_figure_beats_a_dull_background() {
        let c = cover(|x, _| if x < 14 { [225, 40, 35] } else { [52, 56, 110] });
        assert!(c.r() > 200 && c.b() < 90, "{c:?}");
    }

    #[test]
    fn a_speck_does_not() {
        let c = cover(|x, y| if x < 5 && y < 5 { [255, 0, 0] } else { [40, 90, 190] });
        assert!(c.b() > 200 && c.r() < 90, "{c:?}");
    }

    #[test]
    fn colour_on_a_mostly_black_cover_counts() {
        // Thin green stems on black, as on "October Rust".
        let c = cover(|x, _| if x % 16 < 2 { [89, 110, 70] } else { [4, 4, 4] });
        assert!(c.g() > 200 && c.b() < 180, "{c:?}");
        // Bright but grey, on black.
        let c = cover(|x, _| if x % 16 < 2 { [180, 178, 176] } else { [0; 3] });
        assert!(c.r().abs_diff(c.b()) < 20, "{c:?}");
    }

    #[test]
    fn dark_colours_dont_turn_neon() {
        let c = cover(|_, _| [10, 70, 35]);
        assert!(c.g() > 190 && c.r() > 100 && c.b() > 110, "{c:?}");
        // These have always been this strong.
        assert_eq!(lift([156.0, 7.0, 6.0]), Color32::from_rgb(220, 9, 8));
        assert_eq!(lift([25.0, 50.0, 82.0]), Color32::from_rgb(67, 134, 220));
    }

    #[test]
    fn grey_covers_stay_grey() {
        let c = cover(|x, _| [x as u8 * 3; 3]);
        assert!(c.r().abs_diff(c.b()) < 20, "{c:?}");
    }
}

/// Raise brightness so the colour reads on a dark UI.
fn lift(c: [f32; 3]) -> Color32 {
    let max = c[0].max(c[1]).max(c[2]).max(1.0);
    let k = (220.0 / max).max(1.0);
    let lifted = c.map(|v| (v * k).min(255.0) as u8);
    let (raw, bright) = (Lab::of(&image::Rgb(c.map(|v| v as u8))), Lab::of(&image::Rgb(lifted)));
    // A dark colour can turn neon on the way up, which its cover never was: then it keeps
    // about the strength it has there.
    let gain = bright.chroma() - raw.chroma();
    let calm = ((gain - 0.09) / 0.02).clamp(0.0, 1.0);
    if calm <= 0.0 {
        return Color32::from_rgb(lifted[0], lifted[1], lifted[2]);
    }
    let want = bright.chroma() + (bright.chroma().min(raw.chroma() * 1.3) - bright.chroma()) * calm;
    let [r, g, b] = bright.tinted(want / bright.chroma()).srgb();
    Color32::from_rgb(r, g, b)
}

/// A neutral backdrop for when nothing is playing.
pub fn idle() -> Art {
    let n = SIZE as usize;
    let mut rgba = Vec::with_capacity(n * n * 4);
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = (x as f32 / n as f32, y as f32 / n as f32);
            let r = 40.0 + 70.0 * (1.0 - fy) * fx;
            let g = 18.0 + 10.0 * fy;
            let b = 46.0 + 60.0 * fy * (1.0 - fx);
            rgba.extend_from_slice(&[r as u8, g as u8, b as u8, 255]);
        }
    }
    Art { fine: rgba.clone(), rgba, accent: Color32::from_rgb(0xff, 0x4e, 0x6a) }
}
