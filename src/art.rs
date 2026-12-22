//! Album-art processing for the animated background and accent colours.
//!
//! Follows Kawarp's pipeline (MIT, Better Lyrics, used by better-lyrics-shaders):
//! tint the dark areas, then blur heavily. Kawarp does this on the GPU every frame;
//! here it runs once per track on a 64×64 image, so the per-frame shader is cheap.

use egui::Color32;

pub const SIZE: u32 = 64;

#[derive(Clone)]
pub struct Art {
    /// SIZE×SIZE RGBA, already tinted and blurred.
    pub rgba: Vec<u8>,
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
    for _ in 0..3 {
        px = box_blur(&px, SIZE as usize, 6);
    }
    let rgba = px.iter().flat_map(|p| [p[0] as u8, p[1] as u8, p[2] as u8, 255]).collect();
    Ok(Art { rgba, accent })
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
    let mut n = 0.0f32;

    for p in img.pixels() {
        let r = p[0] as f32 / 255.0;
        let g = p[1] as f32 / 255.0;
        let b = p[2] as f32 / 255.0;
        n += 1.0;

        let max = r.max(g).max(b);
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
    if total_chroma <= (n * 0.025).max(1.0) {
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
        share.sqrt() * (c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]))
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
    fn grey_covers_stay_grey() {
        let c = cover(|x, _| [x as u8 * 3; 3]);
        assert!(c.r().abs_diff(c.b()) < 20, "{c:?}");
    }
}

/// Raise brightness so the colour reads on a dark UI.
fn lift(c: [f32; 3]) -> Color32 {
    let max = c[0].max(c[1]).max(c[2]).max(1.0);
    let k = (220.0 / max).max(1.0);
    Color32::from_rgb((c[0] * k).min(255.0) as u8, (c[1] * k).min(255.0) as u8, (c[2] * k).min(255.0) as u8)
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
    Art { rgba, accent: Color32::from_rgb(0xff, 0x4e, 0x6a) }
}
