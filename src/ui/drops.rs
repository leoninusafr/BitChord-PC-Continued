//! The covers of a station's deck while one song is mixed into the next, as drops of water:
//! the next one flows into the record from the right, the picture there turns into it, and
//! the last one comes off as a small drop on the left. The record itself stays in its place.

use egui::{Color32, Mesh, Pos2, Rect, Stroke, TextureId, Ui, Vec2, vec2};

use super::widgets::disc_url;
use crate::model::Thumb;
use crate::sleeve::noise1;
use crate::theme;
use crate::water::Style;

/// The size of a drop, next to the record.
const DROP: f32 = 0.46;
/// From how far apart two of them reach for each other.
const REACH: f32 = 0.6;

fn smooth(from: f32, to: f32, x: f32) -> f32 {
    let x = ((x - from) / (to - from)).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// The two distances as one surface: closer than `reach`, they grow a bridge.
fn join(a: f32, b: f32, reach: f32) -> f32 {
    let v = (reach - (a - b).abs()).max(0.0) / reach;
    a.min(b) - v * v * reach * 0.25
}

/// Where the drops are, `x` (0 to 1) of the way through a mix. The record is a circle of
/// radius 1 around 0, and everything lies on the line through it.
struct Drops {
    /// How far the next one has come in, and the last one gone out.
    enter: f32,
    leave: f32,
    slot: f32,
    record: f32,
    reach_in: f32,
    reach_out: f32,
}

impl Drops {
    fn new(x: f32, slot: f32) -> Self {
        Self {
            enter: smooth(0.0, 0.6, x),
            leave: smooth(0.36, 1.0, x),
            slot,
            // Fuller while both are in it; slowly, or it looks like it bounces.
            record: 1.0 + 0.035 * (smooth(0.12, 0.5, x) - smooth(0.5, 0.92, x)),
            reach_in: (REACH * smooth(0.0, 0.2, x) * (1.0 - smooth(0.42, 0.6, x))).max(1e-3),
            reach_out: (REACH * smooth(0.38, 0.55, x) * (1.0 - smooth(0.84, 1.0, x))).max(1e-3),
        }
    }

    fn next(&self) -> f32 {
        self.slot * (1.0 - self.enter)
    }

    fn last(&self) -> f32 {
        -self.slot * self.leave
    }

    /// How far a point is outside the record, the next drop and the last one.
    fn apart(&self, p: Vec2) -> [f32; 3] {
        [p.length() - self.record, (p - vec2(self.next(), 0.0)).length() - DROP, (p - vec2(self.last(), 0.0)).length() - DROP]
    }

    fn outside(&self, p: Vec2) -> f32 {
        let [record, next, last] = self.apart(p);
        join(join(record, next, self.reach_in), last, self.reach_out)
    }

    /// The pieces the water is in, from left to right: where each starts and ends.
    fn pieces(&self) -> Vec<(f32, f32)> {
        const STEP: f32 = 0.02;
        let wet = |x: f32| self.outside(vec2(x, 0.0)) < 0.0;
        // Where it changes between `dry` and `inside`.
        let edge = |mut dry: f32, mut inside: f32| {
            for _ in 0..12 {
                let m = 0.5 * (dry + inside);
                if wet(m) { inside = m } else { dry = m }
            }
            inside
        };
        let far = self.slot + DROP + 0.1;
        let (mut all, mut from) = (Vec::new(), None);
        for i in 0..=(2.0 * far / STEP) as i32 + 1 {
            let x = i as f32 * STEP - far;
            match (from, wet(x)) {
                (None, true) => from = Some(edge(x - STEP, x)),
                (Some(start), false) => {
                    all.push((start, edge(x, x - STEP)));
                    from = None;
                }
                _ => {}
            }
        }
        all
    }

    /// How high the water reaches at `x`.
    fn height(&self, x: f32) -> f32 {
        let (mut inside, mut dry) = (0.0, 1.3);
        for _ in 0..12 {
            let m = 0.5 * (inside + dry);
            if self.outside(vec2(x, m)) < 0.0 { inside = m } else { dry = m }
        }
        inside
    }
}

/// One of the drops: how far its cover has turned, how visible it is away from the record,
/// and how far it floats up or down.
#[derive(Clone, Copy)]
pub struct Drop {
    pub angle: f32,
    pub alpha: f32,
    pub lift: f32,
}

pub struct Mix<'a> {
    pub from: &'a [Thumb],
    pub to: &'a [Thumb],
    /// How far through the mix, 0 to 1, and in seconds.
    pub x: f32,
    pub secs: f32,
    /// From the record's centre to a drop's place beside it.
    pub slot: f32,
    pub angle: f32,
    pub next: Drop,
    pub last: Drop,
    pub style: Style,
}

/// How far the next drop has come in and the last one gone out, `x` of the way through.
pub fn ways(x: f32) -> (f32, f32) {
    let d = Drops::new(x, 1.0);
    (d.enter, d.leave)
}

pub fn paint(ui: &Ui, center: Pos2, r: f32, px: u32, mix: &Mix, rim: Stroke) {
    let drops = Drops::new(mix.x, mix.slot / r);
    let texture = |thumbs: &[Thumb]| {
        let (url, uv, _) = disc_url(ui, thumbs, px).filter(|d| d.2)?;
        match egui::Image::new(url).load_for_size(ui.ctx(), Vec2::splat(r * 2.0)) {
            Ok(egui::load::TexturePoll::Ready { texture }) => Some((texture.id, uv)),
            _ => None,
        }
    };
    let (old, new) = (texture(mix.from), texture(mix.to));
    // Solid by the time they touch the record, and until they have come off it.
    let next_alpha = mix.next.alpha + (1.0 - mix.next.alpha) * smooth(0.0, 0.12, mix.x);
    let last_alpha = 1.0 + (mix.last.alpha - 1.0) * smooth(0.86, 1.0, mix.x);
    for (start, end) in drops.pieces() {
        let whole = start < 0.0 && end > 0.0;
        let alpha = if whole { 1.0 } else if start > 0.0 { next_alpha } else { last_alpha };
        piece(ui, center, r, &drops, mix, (start, end), whole, alpha, old, new, rim);
    }
}

#[allow(clippy::too_many_arguments)]
fn piece(ui: &Ui, center: Pos2, r: f32, drops: &Drops, mix: &Mix, (start, end): (f32, f32), whole: bool, alpha: f32, old: Option<(TextureId, Rect)>, new: Option<(TextureId, Rect)>, rim: Stroke) {
    const ROWS: u32 = 20;
    let columns = (((end - start) * 32.0) as u32).max(20);
    // Without the new one, the old stays as it is.
    let k = if new.is_some() { smooth(0.12, 0.9, mix.x) } else { 0.0 };
    let (stir, t) = ((k * std::f32::consts::PI).sin(), mix.secs);
    let ink = mix.style == Style::Ink;
    let at = |x: f32, y: f32, seed| noise1(x, y, seed) - 0.5;
    let [turn, turn_next, turn_last] = [mix.angle, mix.next.angle, mix.last.angle].map(|a| egui::emath::Rot2::from_angle(-a));
    let mut bare = Mesh::default();
    // The record's old picture and its new one, then what the drops bring and take.
    let layers = [old, new, new, old];
    let mut meshes = layers.map(|t| Mesh::with_texture(t.map_or_else(Default::default, |t| t.0)));
    let (mut top, mut bottom) = (Vec::new(), Vec::new());
    for i in 0..=columns {
        let along = 0.5 - 0.5 * (i as f32 / columns as f32 * std::f32::consts::PI).cos();
        let x = start + (end - start) * along;
        let high = if i == 0 || i == columns { 0.0 } else { drops.height(x) };
        // A drop that floats takes the bridge with it, not the record.
        let side = ((x.abs() - 1.0) / (drops.slot - 1.0)).clamp(0.0, 1.0);
        let lift = side * if x > 0.0 { mix.next.lift } else { mix.last.lift };
        for j in 0..=ROWS {
            let p = vec2(x, high * (j as f32 / ROWS as f32 * 2.0 - 1.0));
            let pos = center + p * r + vec2(0.0, lift);
            if j == 0 {
                top.push(pos);
            } else if j == ROWS {
                bottom.push(pos);
            }
            bare.colored_vertex(pos, theme::glass(0.07 * alpha));
            let [record, next, last] = drops.apart(p);
            const SOFT: f32 = 0.15;
            let mut show = [0.0, 0.0, smooth(-SOFT, SOFT, record - next) * (1.0 - smooth(0.5, 0.62, mix.x)), smooth(-SOFT, SOFT, record - last) * smooth(0.36, 0.42, mix.x)];
            let mut spot = [Vec2::ZERO; 4];
            let (mut a, mut come) = (Vec2::ZERO, 0.0);
            if whole {
                let q = turn * (p / drops.record) * 0.5;
                let d = q.length();
                let mut w = Vec2::ZERO;
                if k > 0.0 && k < 1.0 {
                    let f = if ink { 3.4 } else { 2.2 };
                    a = vec2(at(q.x * f + t * 0.5 + 40.0, q.y * f + 44.0, 1), at(q.x * f + 49.0, q.y * f + t * 0.4 + 40.0, 2));
                    let s = q * f * 1.7 + a * 2.0;
                    let b = vec2(at(s.x + 57.0 - t * 0.3, s.y + 57.0, 3), at(s.x + 81.0, s.y + 81.0 + t * 0.35, 4));
                    w = (a * 0.75 + b * if ink { 0.6 } else { 0.3 }) * stir;
                    if mix.style == Style::Waves && d > 0.0 {
                        w += q / d * (d * 26.0 - t * 4.0).sin() * 0.035 * stir * (d * 8.0).min(1.0);
                    }
                    // It spreads from where the drop comes in.
                    let from = (p - vec2(0.55 * (1.0 - k), 0.0)).length() * 0.5;
                    let when = if ink {
                        noise1(q.x * 3.0 + b.x * 1.6 + 45.0, q.y * 3.0 + b.y * 1.6 + 45.0, 5) * 0.75 + from * 0.35
                    } else {
                        from * 1.05 + at(q.x * 2.6 + a.x * 1.5 + 45.0, q.y * 2.6 + a.y * 1.5 + 45.0, 5) * 0.55
                    };
                    come = smooth(0.0, 1.0, (k * 1.5 - 0.25 - when + 0.16) / 0.32);
                } else if k >= 1.0 {
                    come = 1.0;
                }
                show[0] = 1.0;
                show[1] = come;
                spot[0] = q - w * 0.62 * (1.0 - 0.65 * come);
                spot[1] = q + w * 0.62 * (0.35 + 0.65 * come);
            } else {
                show[2] = if start > 0.0 { alpha } else { 0.0 };
                show[3] = if start > 0.0 { 0.0 } else { alpha };
            }
            let wave = a * 0.12 * stir;
            spot[2] = turn_next * (p - vec2(drops.next(), 0.0)) * (0.5 / DROP) + wave;
            spot[3] = turn_last * (p - vec2(drops.last(), 0.0)) * (0.5 / DROP) + wave;
            for (n, mesh) in meshes.iter_mut().enumerate() {
                let Some((_, uv)) = layers[n] else { continue };
                let q = (vec2(0.5, 0.5) + spot[n]).clamp(Vec2::ZERO, Vec2::splat(1.0));
                mesh.vertices.push(egui::epaint::Vertex { pos, uv: uv.min + q * uv.size(), color: Color32::WHITE.gamma_multiply(show[n]) });
            }
            if i == 0 || j == 0 {
                continue;
            }
            let v = i * (ROWS + 1) + j;
            let quad = [v, v - 1, v - ROWS - 1, v - ROWS - 2];
            for mesh in meshes.iter_mut().chain([&mut bare]) {
                // Nothing to draw where a layer doesn't show.
                if !mesh.vertices.is_empty() && quad.iter().any(|v| mesh.vertices[*v as usize].color.a() > 0) {
                    mesh.add_triangle(quad[0], quad[1], quad[2]);
                    mesh.add_triangle(quad[1], quad[2], quad[3]);
                }
            }
        }
    }
    let p = ui.painter();
    p.add(bare);
    for mesh in meshes.into_iter().filter(|m| !m.indices.is_empty()) {
        p.add(mesh);
    }
    bottom.reverse();
    // Its ends are single points, in both lists.
    top.extend(bottom.into_iter().skip(1));
    top.pop();
    p.add(egui::Shape::closed_line(top, Stroke::new(rim.width, rim.color.gamma_multiply(alpha))));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drop_flows_in_and_another_comes_off() {
        for slot in [1.7, 1.81, 2.02] {
            let count = |x: f32| Drops::new(x, slot).pieces().len();
            assert_eq!((count(0.0), count(0.35), count(0.5), count(0.65), count(1.0)), (2, 1, 1, 1, 2));
            // Once in, it stays in; once off, it stays off.
            let mut changes = 0;
            for i in 1..=200 {
                changes += (count(i as f32 / 200.0) != count((i - 1) as f32 / 200.0)) as u32;
            }
            assert_eq!(changes, 2);
        }
    }

    #[test]
    fn the_record_stays_and_nothing_jumps() {
        let mut before = Drops::new(0.0, 1.8);
        for i in 1..=400 {
            let d = Drops::new(i as f32 / 400.0, 1.8);
            // The record's own size: fuller by a little, slowly.
            assert!((d.height(0.0) - 1.0).abs() < 0.1 && (d.height(0.0) - before.height(0.0)).abs() < 0.004);
            before = d;
        }
        for x in [0.0, 1.0] {
            let d = Drops::new(x, 1.8);
            assert!((d.height(0.0) - 1.0).abs() < 1e-3 && (d.pieces()[0].0 - if x == 0.0 { -1.0 } else { -2.26 }).abs() < 1e-2);
        }
    }
}
