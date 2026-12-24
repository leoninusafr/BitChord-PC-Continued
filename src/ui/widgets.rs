//! Reusable, hand-painted widgets. Everything custom-painted gets an accessible name
//! (`named`), so screen readers and UI Automation can see and invoke it.

use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Response, Sense, Ui, Vec2, pos2, vec2};

use super::Action;
use crate::model::{Card, Link, Target, Thumb, Track, pick_thumb, sized};
use crate::theme::{self, icon};

pub fn named(resp: Response, name: &str) -> Response {
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    resp
}

/// Single-line text truncated with an ellipsis to `width`. Right-to-left text is put in
/// display order (`bidi`), and cut at its end (the left) when it doesn't fit.
pub fn galley(ui: &Ui, text: &str, font: egui::FontId, color: Color32, width: f32) -> std::sync::Arc<egui::Galley> {
    let width = width.max(10.0);
    let mut job = if !crate::bidi::has_rtl(text) {
        egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color)
    } else if crate::bidi::rtl_base(text) {
        crate::bidi::job(&rtl_fit(ui, text, &font, width), font, color)
    } else {
        crate::bidi::job(text, font, color)
    };
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    ui.fonts_mut(|f| f.layout_job(job))
}

/// Right-to-left `text`, shortened at its logical end with "…" until it fits `width`
/// (egui would cut the right side, the start of the line).
fn rtl_fit(ui: &Ui, text: &str, font: &egui::FontId, width: f32) -> String {
    let fits = |s: &str| ui.fonts_mut(|f| f.layout_job(crate::bidi::job(s, font.clone(), Color32::WHITE)).size().x) <= width;
    if fits(text) {
        return text.to_owned();
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let cut = |n: usize| format!("{}…", text[..chars.get(n).map_or(text.len(), |c| c.0)].trim_end());
    // The most characters that fit with the ellipsis.
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if fits(&cut(mid)) { lo = mid } else { hi = mid - 1 }
    }
    cut(lo)
}

/// Wrapped text, at most `rows` lines.
pub fn galley_wrapped(
    ui: &Ui,
    text: &str,
    font: egui::FontId,
    color: Color32,
    width: f32,
    rows: usize,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font.clone(), color, width.max(10.0));
    job.wrap.max_rows = rows;
    job.wrap.break_anywhere = rows == 1;
    job.wrap.overflow_character = Some('…');
    let g = ui.fonts_mut(|f| f.layout_job(job.clone()));
    if !crate::bidi::has_rtl(text) {
        return g;
    }
    // Wrapped in reading order, then each row put in display order on its own (ordering
    // the whole text first would start the first row with the end of the sentence).
    let mut rows_text = Vec::with_capacity(g.rows.len());
    let mut chars = text.chars();
    for (i, row) in g.rows.iter().enumerate() {
        let mut s: String = chars.by_ref().take(row.char_count_including_newline().0).collect();
        if s.ends_with('\n') {
            s.pop();
        }
        if i + 1 == g.rows.len() && g.elided {
            s = format!("{}…", s.trim_end());
        }
        rows_text.push(s.trim_end().to_owned());
    }
    let mut job = crate::bidi::job(&rows_text.join("\n"), font, color);
    job.halign = g.job.halign;
    ui.fonts_mut(|f| f.layout_job(job))
}

pub fn text_at(ui: &Ui, pos: Pos2, text: &str, font: egui::FontId, color: Color32, width: f32) -> Rect {
    let w = width.max(10.0);
    let g = galley(ui, text, font, color, w);
    let rect = Rect::from_min_size(pos, vec2(g.size().x.min(w), g.size().y));
    let clip = Rect::from_min_size(pos, vec2(w, g.size().y + 4.0)).intersect(ui.clip_rect());
    ui.painter().with_clip_rect(clip).galley(pos, g, color);
    rect
}

/// Continuous Spotify-style horizontal marquee text:
/// - Fits static text when width allows.
/// - If text overflows: smoothly scrolls continuously from right to left, wrapping around
///   with an elegant gap to loop seamlessly and infinitely without reversing direction.
/// - Pauses at the start position (2.0s) so track title is easily readable.
/// - Subtle optical underline on hover (1.5px below baseline).
/// - 60 FPS repaint request during active scrolling.
pub fn marquee_title(
    ui: &mut Ui,
    id: egui::Id,
    max_rect: Rect,
    text: &str,
    font: egui::FontId,
    color: Color32,
    is_playing: bool,
    underline_on_hover: bool,
) -> (Rect, egui::Response) {
    let job = if !crate::bidi::has_rtl(text) {
        egui::text::LayoutJob::simple_singleline(text.to_owned(), font.clone(), color)
    } else {
        crate::bidi::job(text, font.clone(), color)
    };
    let full_galley = ui.fonts_mut(|f| f.layout_job(job));
    let text_w = full_galley.size().x;
    let text_h = full_galley.size().y;
    let max_w = max_rect.width().max(10.0);
    let actual_w = text_w.min(max_w);
    let actual_rect = Rect::from_min_size(max_rect.left_top(), vec2(actual_w, max_rect.height().max(text_h)));
    let resp = ui.interact(actual_rect, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);

    if text_w <= max_w + 1.0 {
        let text_pos = pos2(actual_rect.left(), actual_rect.top() + (actual_rect.height() - text_h) / 2.0);
        ui.painter().galley(text_pos, full_galley, color);
        if resp.hovered() && underline_on_hover {
            let line_y = (text_pos.y + text_h + 0.5).round();
            ui.painter().hline(actual_rect.left()..=(actual_rect.left() + text_w), line_y, egui::Stroke::new(1.0, color));
        }
        return (actual_rect, resp);
    }

    let gap = 42.0f32;
    let cycle_distance = text_w + gap;
    let hovered = resp.hovered();
    let should_scroll = is_playing || hovered;
    let start_key = id.with("marquee-start");
    let text_key = id.with("marquee-text");
    let now = ui.input(|i| i.time);

    let offset = if should_scroll {
        ui.ctx().request_repaint();
        let text_changed = ui.ctx().data(|d| d.get_temp::<String>(text_key).as_deref() != Some(text));
        let start_time = match ui.ctx().data(|d| d.get_temp::<f64>(start_key)) {
            Some(t) if !text_changed => t,
            _ => {
                ui.ctx().data_mut(|d| {
                    d.insert_temp(start_key, now);
                    d.insert_temp(text_key, text.to_owned());
                });
                now
            }
        };
        let t_start_pause = if is_playing { 2.0f64 } else { 0.55f64 };
        let speed = 30.0f64;
        let t_scroll = (cycle_distance as f64) / speed;
        let t_cycle = t_start_pause + t_scroll;
        let phase = (now - start_time).max(0.0) % t_cycle;

        if phase < t_start_pause {
            0.0f32
        } else {
            let dt = phase - t_start_pause;
            (dt * speed) as f32
        }
    } else {
        ui.ctx().data_mut(|d| {
            d.remove::<f64>(start_key);
        });
        0.0f32
    };

    let clip_box = actual_rect.intersect(ui.painter().clip_rect());
    let painter = ui.painter().with_clip_rect(clip_box);

    let y = actual_rect.top() + (actual_rect.height() - text_h) / 2.0;
    let x1 = actual_rect.left() - offset;
    painter.galley(pos2(x1, y), full_galley.clone(), color);

    // Seamless continuous wrap-around: second copy trails after gap
    if should_scroll && offset > 0.0 {
        let x2 = x1 + cycle_distance;
        if x2 < actual_rect.right() {
            painter.galley(pos2(x2, y), full_galley, color);
        }
    }

    if hovered && underline_on_hover {
        let line_y = (y + text_h + 0.5).round();
        painter.hline(actual_rect.left()..=actual_rect.right(), line_y, egui::Stroke::new(1.0, color));
    }

    (actual_rect, resp)
}


/// Single-line text whose artist names are links: underlined on hover, and a click
/// opens the artist's page. Names without a channel id stay plain text.
#[allow(clippy::too_many_arguments)]
pub fn linked_text(
    ui: &Ui,
    pos: Pos2,
    text: &str,
    links: &[Link],
    font: egui::FontId,
    color: Color32,
    width: f32,
    acts: &mut Vec<Action>,
) -> Rect {
    let g = galley(ui, text, font, color, width);
    let rect = Rect::from_min_size(pos, g.size());
    // Names are found in the text as shown: right-to-left text is reordered, its names
    // with it, and they no longer come in reading order.
    let shown = g.job.text.clone();
    let rtl = crate::bidi::has_rtl(text);
    let mut search_from = 0;
    for (i, l) in links.iter().enumerate() {
        let Some(id) = &l.id else { continue };
        let name = crate::bidi::visual(&l.name);
        let from = if rtl { 0 } else { search_from };
        let Some(off) = shown[from..].find(name.as_ref()) else { continue };
        let start = from + off;
        let end = start + name.len();
        search_from = end;
        let c0 = shown[..start].chars().count();
        let c1 = shown[..end].chars().count();
        let x0 = g.pos_from_cursor(egui::text::CCursor::new(c0)).min.x;
        let x1 = g.pos_from_cursor(egui::text::CCursor::new(c1)).min.x;
        if x1 - x0 < 2.0 {
            continue; // truncated away
        }
        let r = Rect::from_min_max(pos2(pos.x + x0, rect.top()), pos2(pos.x + x1, rect.bottom()));
        let resp = ui.interact(r, ui.scope_id().with(("artist-link", text, i, pos.x as i32, pos.y as i32)), Sense::click());
        let resp = named(resp, &l.name).on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.hovered() {
            ui.painter().hline(r.x_range(), r.bottom() - 1.0, egui::Stroke::new(1.0, color));
        }
        if resp.clicked() {
            acts.push(Action::Open(Target::Artist(id.clone())));
        }
        let artist_id = id.clone();
        let artist_name = l.name.clone();
        resp.context_menu(|ui| {
            ui.set_width(210.0);
            ui.add_space(3.0);
            if menu_action(ui, Some(icon::USER), &format!("Go to {artist_name}")) {
                acts.push(Action::Open(Target::Artist(artist_id.clone())));
            }
            if menu_action_block(ui, &format!("Block {artist_name}")) {
                acts.push(Action::BlockArtist(artist_id.clone(), artist_name.clone()));
            }
            ui.add_space(3.0);
        });
    }
    ui.painter().galley(pos, g, color);
    rect
}

pub fn icon_at(ui: &Ui, center: Pos2, glyph: char, size: f32, color: Color32) {
    // Centred on the drawn shape: egui places these glyphs flush left in their box
    // (dropping the font's side bearing) and a little high, so box-centring is off.
    let g = ui.painter().layout_no_wrap(glyph.to_string(), theme::icon_font(size), color);
    let ink = g.mesh_bounds;
    let pos = if ink.is_positive() { center - ink.center().to_vec2() } else { center - g.size() / 2.0 };
    ui.painter().galley(pos, g, color);
}

/// Heart drawn from its parametric curve: an outline, filled by `fill` (0..1). The
/// icon font only has the outline, and a liked song needs to read at a glance.
pub fn heart(ui: &Ui, center: Pos2, size: f32, fill: f32, outline: Color32, fill_color: Color32) {
    use std::f32::consts::TAU;
    // x = 16 sin^3 t, y = 13 cos t - 5 cos 2t - 2 cos 3t - cos 4t spans x ±16, y -17..12;
    // shift so the box is centred, flip y for screen space.
    static UNIT: std::sync::OnceLock<Vec<Vec2>> = std::sync::OnceLock::new();
    let unit = UNIT.get_or_init(|| {
        (0..64)
            .map(|i| {
                let t = i as f32 / 64.0 * TAU;
                let x = 16.0 * t.sin().powi(3);
                let y = 13.0 * t.cos() - 5.0 * (2.0 * t).cos() - 2.0 * (3.0 * t).cos() - (4.0 * t).cos();
                vec2(x, -y - 2.5)
            })
            .collect()
    });
    let s = size / 34.0;
    let pts: Vec<Pos2> = unit.iter().map(|v| center + *v * s).collect();
    if fill > 0.0 {
        // The heart is star-shaped around a point just below its middle, so a fan fills it.
        let mut mesh = egui::Mesh::default();
        let c = theme::with_alpha(fill_color, fill * fill_color.a() as f32 / 255.0);
        mesh.colored_vertex(center + vec2(0.0, 1.0 * s), c);
        for p in &pts {
            mesh.colored_vertex(*p, c);
        }
        let n = pts.len() as u32;
        for i in 0..n {
            mesh.add_triangle(0, 1 + i, 1 + (i + 1) % n);
        }
        ui.painter().add(egui::Shape::mesh(mesh));
    }
    // Separate segments with round joins: a closed polyline mitres the tip and the
    // notch into long spikes.
    let w = 1.7;
    for (i, p) in pts.iter().enumerate() {
        let q = pts[(i + 1) % pts.len()];
        ui.painter().line_segment([*p, q], egui::Stroke::new(w, outline));
        ui.painter().circle_filled(*p, w / 2.0, outline);
    }
}

/// Circular icon button with an animated hover halo.
pub fn icon_button(ui: &mut Ui, glyph: char, size: f32, name: &str, active: bool) -> Response {
    let d = size + 16.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(d), Sense::click());
    let resp = named(resp, name).on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    if h > 0.0 {
        ui.painter().circle_filled(rect.center(), d / 2.0, theme::glass(0.10 * h));
    }
    let color = if active { theme::text() } else { theme::lerp_color(theme::text_dim(), theme::text(), h) };
    let press = if resp.is_pointer_button_down_on() { 0.9 } else { 1.0 };
    icon_at(ui, rect.center(), glyph, size * press, color);
    resp
}

/// Rounded pill button. `primary` = white with dark text (YouTube Music's Play button).
pub fn pill(ui: &mut Ui, label: &str, glyph: Option<char>, primary: bool) -> Response {
    pill_min_w(ui, label, glyph, primary, 0.0)
}

pub fn pill_min_w(ui: &mut Ui, label: &str, glyph: Option<char>, primary: bool, min_w: f32) -> Response {
    // Laid out once; the colour is given when it's painted.
    let text = ui.painter().layout_no_wrap(label.to_owned(), theme::semibold(14.0), Color32::PLACEHOLDER);
    let icon_w = if glyph.is_some() { 24.0 } else { 0.0 };
    let content_w = text.size().x + icon_w;
    let total_w = (content_w + 36.0).max(min_w);
    let (rect, resp) = ui.allocate_exact_size(vec2(total_w, 38.0), Sense::click());
    let resp = named(resp, label).on_hover_cursor(egui::CursorIcon::PointingHand);
    let pressed = resp.is_pointer_button_down_on();
    let h = crate::glass::spring_val(ui.ctx(), resp.id.with("h"), if resp.hovered() { 1.0 } else { 0.0 }, crate::glass::Tuning::SNAP);
    let press = crate::glass::spring_val(ui.ctx(), resp.id.with("p"), if pressed { 1.0 } else { 0.0 }, crate::glass::Tuning::PRESS);
    let r = rect.shrink(1.2 * press);
    let (fill, fg) = if primary {
        if theme::light() { (theme::lerp_color(theme::text(), Color32::BLACK, h), Color32::WHITE) } else { (theme::lerp_color(Color32::from_gray(240), Color32::WHITE, h), Color32::from_gray(12)) }
    } else {
        (theme::glass(0.10 + 0.08 * h), theme::text())
    };
    if !primary && crate::glass::paint_glass(ui, r, crate::glass::GlassStyle::button(!theme::light(), 19.0, resp.hovered(), pressed)) {
        if h > 0.01 {
            ui.painter().rect_filled(r, 19.0, theme::glass(0.06 * h));
        }
    } else {
        ui.painter().rect_filled(r, 19.0, fill);
    }
    let mut x = r.center().x - content_w / 2.0;
    if let Some(g) = glyph {
        if g == icon::PLAY || g == icon::PAUSE {
            play_pause_glyph(ui, pos2(x + 8.0, r.center().y), 6.5, fg, g == icon::PAUSE);
        } else {
            icon_at(ui, pos2(x + 8.0, r.center().y), g, 17.0, fg);
        }
        x += icon_w;
    }
    ui.painter().galley(pos2(x, r.center().y - text.size().y / 2.0), text, fg);
    resp
}

/// Selectable chip (home moods, library tabs).
pub fn chip(ui: &mut Ui, label: &str, selected: bool) -> Response {
    let text = ui.painter().layout_no_wrap(label.to_owned(), theme::semibold(13.5), Color32::PLACEHOLDER);
    let (rect, resp) = ui.allocate_exact_size(vec2(text.size().x + 28.0, 34.0), Sense::click());
    let resp = named(resp, label).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let s = theme::anim_bool(ui.ctx(), resp.id.with("s"), selected, 0.2);
    use crate::preset::ChipStyle;
    let style = crate::preset::active().app.chip;
    let radius = (crate::preset::active().chrome.radius * 0.55).clamp(4.0, 17.0);
    let (on_fill, on_fg) = match style {
        ChipStyle::Accent => {
            let a = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
            (a, if a.r() as u32 + a.g() as u32 + a.b() as u32 > 480 { Color32::from_gray(15) } else { Color32::WHITE })
        }
        _ => (theme::text(), theme::on_text()),
    };
    let off_fill = if style == ChipStyle::Outline { theme::glass(0.04 * h) } else { theme::glass(0.09 + 0.06 * h) };
    let fill = theme::lerp_color(off_fill, on_fill, s);
    ui.painter().rect_filled(rect, radius, fill);
    if style == ChipStyle::Outline {
        ui.painter().rect_stroke(rect, radius, egui::Stroke::new(1.0, theme::glass(0.3 * (1.0 - s))), egui::StrokeKind::Inside);
    }
    let fg = theme::lerp_color(theme::text(), on_fg, s);
    ui.painter().galley(rect.center() - text.size() / 2.0, text, fg);
    resp
}

/// The size to fetch an image at for `px` pixels: rounded up to a few fixed steps, so
/// resizing the window doesn't fetch a new size every frame and small covers (rows,
/// sidebar, player bar) share one download.
fn fetch_px(px: u32) -> u32 {
    const STEPS: [u32; 9] = [60, 120, 180, 240, 360, 544, 720, 960, 1200];
    STEPS.into_iter().find(|&s| s >= px).unwrap_or(1200)
}

/// The cover URL to paint at `px`: that size once it has loaded, else the size shown
/// last for the same cover. A cover that changes size (going full screen, resizing the
/// window) keeps showing instead of blanking until the new size arrives, or for good
/// if that download fails.
fn steady_url(ctx: &egui::Context, base: &str, px: u32) -> String {
    let want = sized(base, px);
    let id = egui::Id::unique(("cover-shown", base));
    let ready = matches!(egui::Image::new(want.as_str()).load_for_size(ctx, Vec2::splat(px as f32)), Ok(egui::load::TexturePoll::Ready { .. }));
    if ready {
        ctx.data_mut(|d| d.insert_temp(id, px));
        return want;
    }
    match ctx.data(|d| d.get_temp::<u32>(id)) {
        Some(shown) if shown != px => sized(base, shown),
        _ => want,
    }
}

/// Liked Music gradient cover (YouTube Music inspired: deep purple at the top fading to warm rose-pink at the bottom)
/// with a crisp white vector heart replacing the old thumbs-up icon.
pub fn paint_liked_cover(ui: &Ui, rect: Rect, radius: f32) {
    paint_liked_cover_zoom(ui, rect, radius, 1.0);
}

pub fn paint_liked_cover_zoom(ui: &Ui, rect: Rect, radius: f32, zoom: f32) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let r = radius.min(rect.width() * 0.5).min(rect.height() * 0.5);
    let c_top_l = Color32::from_rgb(95, 20, 160);
    let c_top_r = Color32::from_rgb(135, 30, 175);
    let c_bot_l = Color32::from_rgb(225, 40, 120);
    let c_bot_r = Color32::from_rgb(250, 70, 145);

    let grad_at = |p: Pos2| -> Color32 {
        let u = ((p.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
        let v = ((p.y - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0);
        let top = theme::lerp_color(c_top_l, c_top_r, u);
        let bot = theme::lerp_color(c_bot_l, c_bot_r, u);
        theme::lerp_color(top, bot, v)
    };

    let mut mesh = egui::Mesh::default();
    let center = rect.center();
    mesh.colored_vertex(center, grad_at(center));

    // Perimeter points clockwise: top-left, top-right, bottom-right, bottom-left corners
    let corners = [
        (pos2(rect.left() + r, rect.top() + r), std::f32::consts::PI, std::f32::consts::FRAC_PI_2 * 3.0),
        (pos2(rect.right() - r, rect.top() + r), std::f32::consts::FRAC_PI_2 * 3.0, std::f32::consts::TAU),
        (pos2(rect.right() - r, rect.bottom() - r), 0.0, std::f32::consts::FRAC_PI_2),
        (pos2(rect.left() + r, rect.bottom() - r), std::f32::consts::FRAC_PI_2, std::f32::consts::PI),
    ];
    let steps = 6usize;
    let mut ring_count = 0u32;
    for (cc, a0, a1) in corners {
        for s in 0..=steps {
            let a = a0 + (a1 - a0) * (s as f32 / steps as f32);
            let pt = pos2(cc.x + r * a.cos(), cc.y + r * a.sin());
            mesh.colored_vertex(pt, grad_at(pt));
            ring_count += 1;
        }
    }
    for i in 0..ring_count {
        let next = if i + 1 < ring_count { i + 2 } else { 1 };
        mesh.add_triangle(0, i + 1, next);
    }
    ui.painter().add(egui::Shape::mesh(mesh));
    ui.painter().rect_stroke(rect, radius, egui::Stroke::new(1.0, theme::glass(0.18)), egui::StrokeKind::Inside);
    let heart_size = (rect.width() * 0.38).clamp(16.0, 92.0) * zoom;
    super::glyphs::draw(ui, rect.center(), heart_size, super::glyphs::HEART_FILLED, Color32::WHITE);
}

/// Paint a cover image (square-cropped, CDN-resized) with a placeholder underneath.
pub fn paint_cover(ui: &Ui, rect: Rect, thumbs: &[Thumb], radius: f32, zoom: f32) {
    let px = (rect.width() * ui.ctx().pixels_per_point()) as u32;
    paint_cover_px(ui, rect, thumbs, radius, zoom, px);
}

/// A [`paint_cover`] that dissolves from the sleeve this slot showed last when the
/// track changes, the way the reference hands the artwork over. `site` is a stable id
/// per sleeve.
pub fn paint_cover_xfade(ui: &Ui, site: egui::Id, rect: Rect, thumbs: &[Thumb], radius: f32, zoom: f32) {
    let px = (rect.width() * ui.ctx().pixels_per_point()) as u32;
    paint_cover_xfade_px(ui, site, rect, thumbs, radius, zoom, px);
}

/// [`paint_cover_xfade`] fetching the image at `px` rather than the drawn size (see
/// [`paint_cover_px`]).
pub fn paint_cover_xfade_px(ui: &Ui, site: egui::Id, rect: Rect, thumbs: &[Thumb], radius: f32, zoom: f32, px: u32) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let px = fetch_px(px);
    ui.painter().rect_filled(rect, radius, theme::glass(0.07));
    let Some(t) = pick_thumb(thumbs, px.min(544)) else {
        icon_at(ui, rect.center(), icon::MUSIC, rect.width() * 0.3, theme::text_faint());
        return;
    };
    let mut uv = t.square_uv();
    if zoom > 1.0 {
        let c = uv.center();
        let half = uv.size() / (2.0 * zoom);
        uv = Rect::from_center_size(c, half * 2.0);
    }
    let url = steady_url(ui.ctx(), &t.url, px);
    let ready = matches!(egui::Image::new(&url).load_for_size(ui.ctx(), rect.size()), Ok(egui::load::TexturePoll::Ready { .. }));
    if !ready {
        for &fallback_px in &[120u32, 226] {
            if fallback_px < px {
                let fb_url = sized(&t.url, fallback_px);
                if matches!(egui::Image::new(&fb_url).load_for_size(ui.ctx(), Vec2::splat(fallback_px as f32)), Ok(egui::load::TexturePoll::Ready { .. })) {
                    paint_remote(ui, &fb_url, rect, radius, uv, Color32::WHITE);
                    break;
                }
            }
        }
        // Subtle loading indicator in the bottom-right corner while full resolution loads.
        let c = pos2(rect.right() - 14.0, rect.bottom() - 14.0);
        ui.painter().circle_filled(c, 8.5, Color32::from_black_alpha(120));
        let t_now = ui.ctx().input(|i| i.time);
        let a0 = (t_now * 4.5) as f32;
        let pts: Vec<Pos2> = (0..=10)
            .map(|i| {
                let ang = a0 + (i as f32 / 10.0) * std::f32::consts::TAU * 0.65;
                pos2(c.x + ang.cos() * 4.5, c.y + ang.sin() * 4.5)
            })
            .collect();
        ui.painter().add(egui::Shape::line(pts, egui::Stroke::new(1.5, Color32::from_white_alpha(200))));
        ui.ctx().request_repaint();
    }
    cover_xfade(ui, site, rect, radius, &url, uv, Color32::WHITE);
}

/// [`paint_cover`] fetching the image at `px` rather than the drawn size. A cover that
/// animates in size must ask for one fixed size: every new size is a new download,
/// blank until it arrives.
pub fn paint_cover_px(ui: &Ui, rect: Rect, thumbs: &[Thumb], radius: f32, zoom: f32, px: u32) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let px = fetch_px(px);
    ui.painter().rect_filled(rect, radius, theme::glass(0.07));
    let Some(t) = pick_thumb(thumbs, px.min(544)) else {
        icon_at(ui, rect.center(), icon::MUSIC, rect.width() * 0.3, theme::text_faint());
        return;
    };
    let mut uv = t.square_uv();
    if zoom > 1.0 {
        // Zoom by cropping the UV rect: stays inside the rounded corners.
        let c = uv.center();
        let half = uv.size() / (2.0 * zoom);
        uv = Rect::from_center_size(c, half * 2.0);
    }
    let url = steady_url(ui.ctx(), &t.url, px);
    paint_remote(ui, &url, rect, radius, uv, Color32::WHITE);
}

/// Paint the cover cropped to fill `rect` (any aspect), tinted, for full-bleed backdrops.
pub fn paint_cover_fill(ui: &Ui, rect: Rect, thumbs: &[Thumb], tint: Color32) {
    let ppp = ui.ctx().pixels_per_point();
    let px = fetch_px((rect.width().max(rect.height()) * ppp) as u32).clamp(200, 1200);
    let Some(t) = pick_thumb(thumbs, px) else { return };
    let uv = t.square_uv();
    // Crop the square to the rect's aspect ratio, keeping the centre.
    let aspect = rect.width() / rect.height().max(1.0);
    let size = if aspect >= 1.0 { vec2(uv.width(), uv.height() / aspect) } else { vec2(uv.width() * aspect, uv.height()) };
    let url = steady_url(ui.ctx(), &t.url, px);
    paint_remote(ui, &url, rect, 0.0, Rect::from_center_size(uv.center(), size), tint);
}

/// Start loading a cover at `px` without drawing it, so it's ready when it appears.
pub fn preload_cover(ctx: &egui::Context, thumbs: &[Thumb], px: u32) {
    let px = fetch_px(px);
    if let Some(t) = pick_thumb(thumbs, px.min(544)) {
        let _ = egui::Image::new(sized(&t.url, px)).load_for_size(ctx, Vec2::splat(px as f32));
    }
}

/// The cover as a disc rotated by `angle` (radians): a textured triangle fan, since
/// egui's image rotation doesn't round corners. Fetched at `px` (see [`paint_cover_px`]).
/// Dissolves between tracks like [`paint_cover_xfade`].
#[allow(clippy::too_many_arguments)]
pub fn paint_disc(ui: &Ui, site: egui::Id, center: Pos2, r: f32, thumbs: &[Thumb], angle: f32, tint: Color32, px: u32) {
    ui.painter().circle_filled(center, r, theme::glass(0.07));
    let Some((url, uv, ready)) = disc_url(ui, thumbs, px) else { return };
    // The first one here fades in when it has downloaded; later ones dissolve from it.
    let once = site.with("disc-once");
    let shown = ready || ui.ctx().data(|d| d.get_temp::<bool>(once)).unwrap_or(false);
    ui.ctx().data_mut(|d| d.insert_temp(once, shown));
    let come = theme::anim_bool(ui.ctx(), site.with("disc-in"), shown, 0.35);
    dissolve(ui, site, &url, uv, ready, &mut |u, uv, a| {
        disc_at(ui, center, r, u, uv, angle, tint.gamma_multiply(a * come));
    });
}

/// Part of a station's picture as a disc (see `crate::sleeve`). A new one is painted in the
/// background, and dissolves in over the last when it's there. False while there is none.
#[allow(clippy::too_many_arguments)]
pub fn paint_station_art(ui: &Ui, site: egui::Id, center: Pos2, r: f32, url: &str, uv: Rect, angle: f32, tint: Color32) -> bool {
    let ctx = ui.ctx();
    let ready = matches!(egui::Image::new(url).load_for_size(ctx, Vec2::splat(r * 2.0)), Ok(egui::load::TexturePoll::Ready { .. }));
    let last = site.with("art-last");
    let url = if ready {
        ctx.data_mut(|d| d.insert_temp(last, url.to_owned()));
        url.to_owned()
    } else {
        match ctx.data(|d| d.get_temp::<String>(last)) {
            Some(old) => old,
            None => return false,
        }
    };
    let come = theme::anim(ctx, site.with("art-in"), 1.0, 0.35);
    dissolve(ui, site, &url, uv, true, &mut |u, uv, a| {
        disc_at(ui, center, r, u, uv, angle, tint.gamma_multiply(a * come));
    });
    true
}

/// One cover turning into another as a disc, `k` (0 to 1) of the way and `t` seconds in:
/// both are stirred, and the new one comes through from the middle, or in streaks for ink.
#[allow(clippy::too_many_arguments)]
pub fn paint_morph(ui: &Ui, center: Pos2, r: f32, from: &[Thumb], to: &[Thumb], px: u32, angle: f32, k: f32, t: f32, style: crate::water::Style) {
    use crate::sleeve::noise1;
    use crate::water::Style;
    const RINGS: u32 = 30;
    const SPOKES: u32 = 90;
    ui.painter().circle_filled(center, r, theme::glass(0.07));
    let texture = |thumbs: &[Thumb]| {
        let (url, uv, _) = disc_url(ui, thumbs, px).filter(|d| d.2)?;
        match egui::Image::new(url).load_for_size(ui.ctx(), Vec2::splat(r * 2.0)) {
            Ok(egui::load::TexturePoll::Ready { texture }) => Some((texture.id, uv)),
            _ => None,
        }
    };
    let (old, new) = (texture(from), texture(to));
    // Without the new one, the old stays as it is.
    let k = if new.is_some() { k.clamp(0.0, 1.0) } else { 0.0 };
    let ink = style == Style::Ink;
    let stir = (k * std::f32::consts::PI).sin();
    let at = |x: f32, y: f32, seed| noise1(x, y, seed) - 0.5;
    let mut mesh = [old, new].map(|t| egui::Mesh::with_texture(t.map_or_else(Default::default, |t| t.0)));
    for i in 0..=RINGS {
        for j in 0..=SPOKES {
            let turn = j as f32 / SPOKES as f32 * std::f32::consts::TAU;
            let p = Vec2::angled(turn) * 0.5 * (i as f32 / RINGS as f32);
            let d = p.length();
            let (mut w, mut come) = (Vec2::ZERO, k);
            if k > 0.0 && k < 1.0 {
                let f = if ink { 3.4 } else { 2.2 };
                // The seam between the last spoke and the first closes, as these go by place.
                let a = vec2(at(p.x * f + t * 0.5 + 40.0, p.y * f + 44.0, 1), at(p.x * f + 49.0, p.y * f + t * 0.4 + 40.0, 2));
                let q = p * f * 1.7 + a * 2.0;
                let b = vec2(at(q.x + 57.0 - t * 0.3, q.y + 57.0, 3), at(q.x + 81.0, q.y + 81.0 + t * 0.35, 4));
                w = (a * 0.75 + b * if ink { 0.6 } else { 0.3 }) * stir;
                if style == Style::Waves && d > 0.0 {
                    w += p / d * (d * 26.0 - t * 4.0).sin() * 0.035 * stir * (d * 8.0).min(1.0);
                }
                let when = if ink {
                    noise1(p.x * 3.0 + b.x * 1.6 + 45.0, p.y * 3.0 + b.y * 1.6 + 45.0, 5) * 0.75 + d * 0.35
                } else {
                    d * 1.05 + at(p.x * 2.6 + a.x * 1.5 + 45.0, p.y * 2.6 + a.y * 1.5 + 45.0, 5) * 0.55
                };
                let x = ((k * 1.5 - 0.25 - when + 0.16) / 0.32).clamp(0.0, 1.0);
                come = x * x * (3.0 - 2.0 * x);
            }
            let pos = center + Vec2::angled(turn + angle) * (d * 2.0 * r);
            let moves = [w * 0.62 * (0.35 + 0.65 * come), w * -0.62 * (1.0 - 0.65 * come)];
            for (n, (mesh, tex)) in mesh.iter_mut().zip([old, new]).enumerate() {
                let Some((_, uv)) = tex else { continue };
                let q = (vec2(0.5, 0.5) + p + moves[n]).clamp(Vec2::ZERO, Vec2::splat(1.0));
                let color = if n == 0 { Color32::WHITE } else { Color32::WHITE.gamma_multiply(come) };
                mesh.vertices.push(egui::epaint::Vertex { pos, uv: uv.min + q * uv.size(), color });
                if i > 0 && j > 0 {
                    let v = i * (SPOKES + 1) + j;
                    mesh.add_triangle(v, v - 1, v - SPOKES - 1);
                    mesh.add_triangle(v - 1, v - SPOKES - 1, v - SPOKES - 2);
                }
            }
        }
    }
    let [under, over] = mesh;
    if old.is_some() {
        ui.painter().add(egui::Shape::mesh(under));
    }
    if new.is_some() && k > 0.0 {
        ui.painter().add(egui::Shape::mesh(over));
    }
}

/// Whether [`paint_disc`] has this cover, in any size.
pub fn disc_ready(ui: &Ui, thumbs: &[Thumb], px: u32) -> bool {
    disc_url(ui, thumbs, px).is_none_or(|(_, _, ready)| ready)
}

fn disc_url(ui: &Ui, thumbs: &[Thumb], px: u32) -> Option<(String, Rect, bool)> {
    let px = fetch_px(px);
    let t = pick_thumb(thumbs, px.min(544))?;
    let mut url = steady_url(ui.ctx(), &t.url, px);
    let loaded = |url: &str| matches!(egui::Image::new(url).load_for_size(ui.ctx(), Vec2::splat(px as f32)), Ok(egui::load::TexturePoll::Ready { .. }));
    let mut ready = loaded(&url);
    if !ready && px > 120 {
        // The small one until the sharp one is here, or for good if that never comes.
        let small = sized(&t.url, 120);
        if loaded(&small) {
            (url, ready) = (small, true);
        }
    }
    Some((url, t.square_uv(), ready))
}

/// One disc, if its texture is ready; false while it downloads (the loader wakes the UI).
fn disc_at(ui: &Ui, center: Pos2, r: f32, url: &str, uv: Rect, angle: f32, tint: Color32) -> bool {
    let Ok(egui::load::TexturePoll::Ready { texture }) = egui::Image::new(url).load_for_size(ui.ctx(), Vec2::splat(r * 2.0)) else { return false };
    let (uc, uh) = (uv.center(), uv.width() / 2.0);
    let mut mesh = egui::Mesh::with_texture(texture.id);
    mesh.vertices.push(egui::epaint::Vertex { pos: center, uv: uc, color: tint });
    let n = 96;
    for i in 0..=n {
        let a = i as f32 / n as f32 * std::f32::consts::TAU;
        let (s, c) = a.sin_cos();
        let (sr, cr) = (a - angle).sin_cos();
        mesh.vertices.push(egui::epaint::Vertex { pos: center + vec2(c, s) * r, uv: uc + vec2(cr * uh, sr * uv.height() / 2.0), color: tint });
        if i > 0 {
            mesh.add_triangle(0, i, i + 1);
        }
    }
    ui.painter().add(egui::Shape::mesh(mesh));
    true
}

/// Seconds a new sleeve takes to dissolve over the last one (calibrated for snappy, buttery transition).
const COVER_XFADE: f64 = 0.35;

/// What a sleeve slot last painted: the image on screen, the one dissolving in over it,
/// and the timestamps that drive the dissolve.
#[derive(Clone)]
struct Shown {
    url: String,
    uv: Rect,
    to: Option<String>,
    /// When the change was first seen, to give up on a cover that never downloads.
    swap_at: f64,
    /// When the dissolve started; None while the incoming image downloads.
    fade_from: Option<f64>,
}

/// Paint `url` into this slot, dissolving from the cover `site` showed last when it
/// changes. The last cover stays up until the new one has downloaded, so a track
/// change never blinks through the placeholder.
fn dissolve(ui: &Ui, site: egui::Id, url: &str, uv: Rect, ready: bool, paint: &mut dyn FnMut(&str, Rect, f32)) {
    let ctx = ui.ctx();
    let now = ctx.input(|i| i.time);
    let key = site.with("cover-shown");
    let Some(mut s) = ctx.data(|d| d.get_temp::<Shown>(key)) else {
        paint(url, uv, 1.0);
        ctx.data_mut(|d| d.insert_temp(key, Shown { url: url.to_owned(), uv, to: None, swap_at: now, fade_from: None }));
        return;
    };
    if s.url == url {
        // Back to what's on screen (or never left): drop any dissolve in flight.
        paint(url, uv, 1.0);
        if s.to.is_some() {
            ctx.data_mut(|d| d.insert_temp(key, Shown { url: url.to_owned(), uv, to: None, swap_at: now, fade_from: None }));
        }
        return;
    }
    if s.to.as_deref() != Some(url) {
        // A new cover arrived (possibly mid-dissolve): dissolve from what is on screen.
        s.to = Some(url.to_owned());
        s.swap_at = now;
        s.fade_from = None;
    }
    if !ready {
        if now - s.swap_at < 0.25 {
            paint(&s.url, s.uv, 1.0);
            ctx.data_mut(|d| d.insert_temp(key, s));
            ctx.request_repaint();
            return;
        }
        // A cover that never arrives: its placeholder beats freezing the old one.
        paint(url, uv, 1.0);
        ctx.data_mut(|d| d.insert_temp(key, Shown { url: url.to_owned(), uv, to: None, swap_at: now, fade_from: None }));
        return;
    }
    let from = *s.fade_from.get_or_insert(now);
    let p = (((now - from) / COVER_XFADE) as f32).clamp(0.0, 1.0);
    let e = theme::ease_in_out(p);
    // Keep outgoing image solid underneath while incoming image cross-dissolves on top (zero dark dip/flash)
    paint(&s.url, s.uv, 1.0);
    paint(url, uv, e);
    if p >= 1.0 {
        s = Shown { url: url.to_owned(), uv, to: None, swap_at: now, fade_from: None };
    } else {
        ctx.request_repaint();
    }
    ctx.data_mut(|d| d.insert_temp(key, s));
}

/// [`paint_remote`] for a sleeve that dissolves between tracks instead of swapping.
fn cover_xfade(ui: &Ui, site: egui::Id, rect: Rect, radius: f32, url: &str, uv: Rect, tint: Color32) {
    let ready = matches!(egui::Image::new(url).load_for_size(ui.ctx(), rect.size()), Ok(egui::load::TexturePoll::Ready { .. }));
    dissolve(ui, site, url, uv, ready, &mut |u, uv, a| paint_remote(ui, u, rect, radius, uv, tint.gamma_multiply(a)));
}

/// Album/playlist/artist/song card with hover zoom, scrim and a play button.
pub fn card(ui: &mut Ui, c: &Card, width: f32, liked: bool, acts: &mut Vec<Action>) {
    let height = width + 58.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let resp = named(resp, &c.title).on_hover_cursor(egui::CursorIcon::PointingHand);
    // contains_pointer, not hovered: the play button on top takes the hover, and the
    // card must stay "hovered" while the pointer is on it or the button would vanish.
    let hovered = resp.contains_pointer() && !pointer_in_chrome(ui.ctx());
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), hovered, 0.22);
    let img = Rect::from_min_size(rect.min, Vec2::splat(width));
    let radius = if c.round { width / 2.0 } else { theme::card_radius().min(width / 2.0) };
    if h > 0.01 && !c.round {
        soft_shadow(ui, img, radius, 14.0 * h, 0.35 * h);
    }
    let is_liked = c.title.eq_ignore_ascii_case("Liked Songs")
        || c.title.eq_ignore_ascii_case("Liked Music")
        || c.title.eq_ignore_ascii_case("Lieblingssongs")
        || matches!(&c.target, Target::Playlist(id) if id == "LM");
    let zoom = 1.0 + 0.05 * h * theme::hover_k();
    let sp_thumb = matches!(&c.target, Target::Playlist(_))
        .then(|| playlist_art_override(ui.ctx(), &c.title))
        .flatten();
    if is_liked {
        paint_liked_cover_zoom(ui, img, radius, zoom);
    } else if let Some(sp_thumb) = sp_thumb {
        paint_cover(ui, img, &[sp_thumb], radius, zoom);
    } else {
        paint_cover(ui, img, &c.thumbs, radius, zoom);
    }
    if h > 0.0 && !c.round {
        ui.painter().rect_filled(img, radius, theme::shade(0.20 * h));
    }
    // Accept dragged songs dropped onto any editable playlist card on Home/Library.
    if let Target::Playlist(pid) = &c.target {
        let drag_key = egui::Id::unique("song-drag-payload");
        let dragged: Option<Track> = ui.ctx().data(|d| d.get_temp::<Option<Track>>(drag_key).flatten());
        let pointer = ui.input(|i| i.pointer.interact_pos().or(i.pointer.hover_pos()));
        let down = ui.input(|i| i.pointer.any_down());
        let editable = pid != "LM" && pid != "SE" && pid != "SS" && !pid.starts_with("RD") && !pid.starts_with("OLAK");
        if editable
            && let Some(ds) = dragged
            && pointer.is_some_and(|p| rect.contains(p))
        {
            let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
            ui.painter().rect_filled(img, radius, theme::with_alpha(accent, 0.25));
            ui.painter().rect_stroke(img, radius, egui::Stroke::new(2.0, accent), egui::StrokeKind::Inside);
            if !down {
                acts.push(Action::AddTrackToPlaylist(pid.clone(), ds));
                ui.ctx().data_mut(|d| d.insert_temp(drag_key, None::<Track>));
            }
        }
    }
    // Play button rises into the corner on hover; on the playing item it stays up
    // and shows pause.
    let active = active_state(ui, &c.target);
    let h = if active.is_some() { 1.0 } else { h };
    let mut play_hit = false;
    if h > 0.01 {
        let center = img.right_bottom() + vec2(-30.0, -30.0 + 8.0 * (1.0 - h));
        let prect = Rect::from_center_size(center, Vec2::splat(44.0));
        let p = ui.interact(prect, resp.id.with("play"), Sense::click());
        let playing = active == Some(true);
        let p = named(p, &format!("{} {}", if playing { "Pause" } else { "Play" }, c.title)).on_hover_cursor(egui::CursorIcon::PointingHand);
        let ph = theme::anim_bool(ui.ctx(), p.id.with("h"), p.hovered(), 0.12);
        let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
        let luma = 0.2126 * accent.r() as f32 + 0.7152 * accent.g() as f32 + 0.0722 * accent.b() as f32;
        let glyph_col = if luma > 145.0 { Color32::from_gray(12) } else { Color32::WHITE };
        soft_shadow(ui, prect, 22.0, 10.0 * h, 0.40 * h);
        ui.painter().circle_filled(center, 22.0 + 2.0 * ph, accent);
        play_pause_glyph(ui, center, 11.0, glyph_col, playing);
        play_hit = p.clicked();
    }
    let tcolor = theme::text();
    let title = galley_wrapped(ui, &c.title, theme::semibold(14.5), tcolor, width, 2);
    let title_h = title.size().y;
    ui.painter().galley(pos2(rect.left(), img.bottom() + 10.0), title, tcolor);
    let sub_y = img.bottom() + 14.0 + title_h;
    linked_text(ui, pos2(rect.left(), sub_y), &c.subtitle, &c.links, theme::regular(13.0), theme::text_dim(), width, acts);
    // Right-click anywhere on the card opens the options menu (Spotify style, clean look without 3-dots button)
    egui::Popup::context_menu(&resp).show(|ui| card_menu_contents(ui, c, liked, acts));

    if play_hit {
        match &c.target {
            _ if active.is_some() => acts.push(Action::TogglePlay),
            Target::Song(t) => acts.push(Action::Radio(t.clone())),
            t => acts.push(Action::PlayCollection(t.clone(), false)),
        }
    } else if resp.clicked() {
        acts.push(Action::Open(c.target.clone()));
    }
}

fn card_menu_contents(ui: &mut Ui, c: &Card, liked: bool, acts: &mut Vec<Action>) {
    match &c.target {
        Target::Song(t) => song_menu(ui, t, liked, None, None, acts),
        Target::Artist(id) => {
            ui.set_width(226.0);
            ui.add_space(3.0);
            if menu_action(ui, Some(icon::PLAY), "Play") {
                acts.push(Action::PlayCollection(Target::Artist(id.clone()), false));
            }
            if menu_action(ui, Some(icon::SHUFFLE), "Shuffle play") {
                acts.push(Action::PlayCollection(Target::Artist(id.clone()), true));
            }
            if menu_action(ui, None, "Open") {
                acts.push(Action::Open(Target::Artist(id.clone())));
            }
            if menu_action_block(ui, "Block artist") {
                acts.push(Action::BlockArtist(id.clone(), c.title.clone()));
            }
            if menu_action(ui, None, "Report AI artist") {
                acts.push(Action::ReportAiArtist(id.clone(), c.title.clone()));
            }
            ui.separator();
            if menu_action(ui, None, "Copy link") {
                acts.push(Action::Share(Target::Artist(id.clone())));
            }
            ui.add_space(3.0);
        }
        t => {
            ui.set_width(226.0);
            ui.add_space(3.0);
            if menu_action(ui, Some(icon::PLAY), "Play") {
                acts.push(Action::PlayCollection(t.clone(), false));
            }
            if menu_action(ui, Some(icon::SHUFFLE), "Shuffle play") {
                acts.push(Action::PlayCollection(t.clone(), true));
            }
            if menu_action(ui, None, "Open") {
                acts.push(Action::Open(t.clone()));
            }
            ui.separator();
            if menu_action(ui, None, "Copy link") {
                acts.push(Action::Share(t.clone()));
            }
            ui.add_space(3.0);
        }
    }
}

fn more_button(ui: &mut Ui, rect: Rect, id: egui::Id, label: &str, alpha: f32) -> Response {
    let response = named(ui.interact(rect, id, Sense::click()), label)
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
    let a = if open { 1.0 } else { alpha };
    if a > 0.01 {
        if response.hovered() || open {
            ui.painter().rect_filled(rect, 7.0, theme::glass(0.16 * a));
        }
        let color = if response.hovered() { theme::text() } else { theme::text_dim() };
        icon_at(ui, rect.center(), icon::ELLIPSIS_VERTICAL, 18.0, theme::with_alpha(color, a));
    }
    response
}

fn menu_row(ui: &mut Ui, label: &str, draw: impl FnOnce(&Ui, Pos2, Color32)) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    let response = named(response, label).on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.hovered() {
        ui.painter().rect_filled(rect, 7.0, theme::glass(0.12));
    }
    let color = if response.hovered() { theme::text() } else { theme::text_dim() };
    draw(ui, pos2(rect.right() - 19.0, rect.center().y), color);
    text_at(ui, pos2(rect.left() + 12.0, rect.center().y - 8.5), label, theme::regular(14.0), theme::text(), (rect.width() - 48.0).max(20.0));
    if response.clicked() { ui.close(); }
    response.clicked()
}

pub fn menu_action(ui: &mut Ui, glyph: Option<char>, label: &str) -> bool {
    menu_row(ui, label, |ui, at, color| match glyph {
        Some(glyph) => icon_at(ui, at, glyph, 16.0, color),
        None => {
            ui.painter().text(at, Align2::CENTER_CENTER, "↗", theme::semibold(17.0), color);
        }
    })
}

/// A menu row marked with a pencil.
pub fn menu_action_pencil(ui: &mut Ui, label: &str) -> bool {
    menu_row(ui, label, |ui, at, color| {
        let p = |x: f32, y: f32| at + vec2(x, y);
        let stroke = egui::Stroke::new(1.5, color);
        ui.painter().add(egui::Shape::closed_line(vec![p(-6.5, 6.5), p(-5.5, 2.6), p(3.2, -6.1), p(6.1, -3.2), p(-2.6, 5.5)], stroke));
        ui.painter().line_segment([p(0.9, -3.8), p(3.8, -0.9)], stroke);
    })
}

/// A menu row marked with the app's own heart, filled once the song is liked.
fn menu_action_star(ui: &mut Ui, liked: bool, label: &str) -> bool {
    menu_row(ui, label, |ui, at, color| {
        let glyph = if liked { super::glyphs::HEART_FILLED } else { super::glyphs::HEART };
        super::glyphs::draw(ui, at, 16.0, glyph, color);
    })
}

/// Draw Spotify-style minus circle icon (⊖)
pub fn draw_minus_circle(ui: &Ui, center: Pos2, radius: f32, stroke_color: Color32, stroke_width: f32) {
    let cx = center.x;
    let cy = center.y;
    let circle_center = pos2(cx, cy);
    ui.painter().circle_stroke(circle_center, radius, egui::Stroke::new(stroke_width, stroke_color));
    let bar_half_w = radius * 0.50;
    ui.painter().line_segment(
        [pos2(cx - bar_half_w, cy), pos2(cx + bar_half_w, cy)],
        egui::Stroke::new(stroke_width, stroke_color),
    );
}

/// A menu row marked with the minus circle block glyph.
pub fn menu_action_block(ui: &mut Ui, label: &str) -> bool {
    menu_row(ui, label, |ui, at, color| {
        draw_minus_circle(ui, at, 7.5, color, 1.4);
    })
}

/// `remove`: the song's row in the open playlist, when it's yours and the song can come out.
pub fn song_menu(ui: &mut Ui, t: &Track, liked: bool, remove: Option<usize>, queue_remove: Option<usize>, acts: &mut Vec<Action>) {
    ui.set_width(226.0);
    ui.add_space(3.0);
    song_actions(ui, t, liked, remove, acts);
    if let Some(qi) = queue_remove {
        if menu_action(ui, Some(icon::LIST_MINUS), "Remove from queue") {
            acts.push(Action::QueueRemove(qi));
        }
    }
    ui.separator();
    if let Some(artist_id) = t.first_artist_id() {
        let artist_name = t.artists.iter().find(|a| a.id.as_deref() == Some(artist_id)).map(|a| a.name.as_str()).unwrap_or("Artist");
        if menu_action(ui, Some(icon::USER), &format!("Go to {artist_name}")) {
            acts.push(Action::Open(Target::Artist(artist_id.to_string())));
        }
        if menu_action_block(ui, &format!("Block {artist_name}")) {
            acts.push(Action::BlockArtist(artist_id.to_string(), artist_name.to_string()));
        }
        if menu_action(ui, None, &format!("Report {artist_name} as AI")) {
            acts.push(Action::ReportAiArtist(artist_id.to_string(), artist_name.to_string()));
        }
    }
    if let Some(album) = &t.album {
        if let Some(album_id) = &album.id {
            if menu_action(ui, Some(icon::DISC_3), "Go to album") {
                acts.push(Action::Open(Target::Album(album_id.clone())));
            }
        }
    }
    ui.separator();
    if menu_action(ui, Some(icon::LIST_PLUS), "Play next") {
        acts.push(Action::PlayNext(t.clone()));
    }
    if menu_action(ui, Some(icon::LIST_MUSIC), "Add to queue") {
        acts.push(Action::Enqueue(t.clone()));
    }
    if menu_action(ui, Some(icon::LIST_MUSIC), "View queue") {
        acts.push(Action::ViewQueue);
    }
    if menu_action(ui, Some(icon::PLAY), "Start radio") {
        acts.push(Action::Radio(t.clone()));
    }
    if menu_action(ui, Some(icon::RADIO), "Add to station") {
        acts.push(Action::AddToStation(t.clone()));
    }
    ui.add_space(3.0);
}

/// The song menu's items, for menus that add their own (now playing's options).
pub fn song_actions(ui: &mut Ui, t: &Track, liked: bool, remove: Option<usize>, acts: &mut Vec<Action>) {
    if menu_action_star(ui, liked, if liked { "Remove like" } else { "Like song" }) {
        acts.push(Action::Like(t.clone(), !liked));
    }
    if menu_action_block(ui, "Block song") {
        acts.push(Action::BlockTrack(t.clone()));
    }
    ui.separator();
    if menu_action(ui, Some(icon::LIST_PLUS), "Add to playlist") {
        acts.push(Action::AddToPlaylist(vec![t.clone()]));
    }
    if let Some(i) = remove
        && menu_action(ui, Some(icon::LIST_MINUS), "Remove from playlist")
    {
        acts.push(Action::RemoveFromPlaylist(vec![i]));
    }
    match crate::downloads::path(&t.id) {
        Some(path) => {
            if menu_action(ui, Some(icon::FOLDER_OPEN), "Show in folder") {
                crate::downloads::show_file(&path);
            }
        }
        None => {
            if menu_action(ui, Some(icon::DOWNLOAD), "Download") {
                acts.push(Action::Download(t.clone()));
            }
        }
    }
}

/// Whether the window is the one in use. When it isn't, decoration stands still: every
/// frame costs the whole UI. (`YTM_WATCHED`: test runs, which never have the focus.)
pub fn watched(ctx: &egui::Context) -> bool {
    static ALWAYS: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("YTM_WATCHED").is_some());
    *ALWAYS || ctx.input(|i| i.focused)
}

/// Seconds since the last frame that asked with this id. For steady motion: egui's
/// `stable_dt` is a guess unless every frame asks for the next at once.
pub fn since_last(ctx: &egui::Context, id: egui::Id) -> f32 {
    let now = ctx.input(|i| i.time);
    let last = ctx.data_mut(|d| std::mem::replace(d.get_temp_mut_or(id, now), now));
    ((now - last) as f32).clamp(0.0, 0.1)
}

/// Soft drop shadow under a rounded rect (e.g. artwork).
pub fn soft_shadow(ui: &Ui, rect: Rect, radius: f32, blur: f32, alpha: f32) {
    let s = egui::epaint::Shadow { offset: [0, (blur * 0.35) as i8], blur: blur as u8, spread: 0, color: theme::shadow(alpha) };
    ui.painter().add(s.as_shape(rect, CornerRadius::same(radius as u8)));
}

/// What's playing, published by the app each frame so cards can show a pause button
/// on the item that's playing.
#[derive(Clone, Default)]
pub struct NowPlaying {
    pub song: Option<String>,
    pub source: Option<Target>,
    pub playing: bool,
}

impl NowPlaying {
    pub fn id() -> egui::Id {
        egui::Id::unique("now-playing")
    }
}

/// `Some(playing)` when `target` is what's loaded: the current song, or the album /
/// playlist / artist the queue came from.
pub fn active_state(ui: &Ui, target: &Target) -> Option<bool> {
    let np = ui.ctx().data(|d| d.get_temp::<NowPlaying>(NowPlaying::id()))?;
    let hit = match target {
        Target::Song(t) => np.source.is_none() && np.song.as_deref() == Some(t.id.as_str()),
        t => np.source.as_ref() == Some(t),
    };
    hit.then_some(np.playing)
}

fn chrome_bounds_id() -> egui::Id {
    egui::Id::unique("chrome-bar-bounds")
}

pub fn set_chrome_bounds(ctx: &egui::Context, bounds: Option<(f32, f32)>) {
    ctx.data_mut(|d| d.insert_temp(chrome_bounds_id(), bounds));
}

pub fn pointer_in_chrome(ctx: &egui::Context) -> bool {
    let Some((top_b, bar_t)) = ctx.data(|d| d.get_temp::<Option<(f32, f32)>>(chrome_bounds_id())).flatten() else {
        return false;
    };
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return false;
    };
    pos.y <= top_b || pos.y >= bar_t - 1.0
}

pub fn sp_playlist_arts_id() -> egui::Id {
    egui::Id::unique("sp-playlist-arts")
}

pub fn playlist_art_override(ctx: &egui::Context, title: &str) -> Option<Thumb> {
    let trimmed = title.trim();
    let needle = trimmed
        .strip_suffix(" from Spotify")
        .or_else(|| trimmed.strip_suffix(" from spotify"))
        .unwrap_or(trimmed)
        .trim()
        .to_ascii_lowercase();
    if needle.is_empty() {
        return None;
    }
    ctx.data(|d| {
        d.get_temp::<std::sync::Arc<std::collections::HashMap<String, Thumb>>>(sp_playlist_arts_id())
            .and_then(|m| m.get(&needle).cloned())
    })
}

/// Round button glyph: pause bars while `active` is playing, otherwise a play triangle.
pub fn play_pause_glyph(ui: &Ui, center: Pos2, r: f32, color: Color32, playing: bool) {
    if playing {
        // Snap every edge to physical pixels so left and right bars are identical at any DPI.
        let ppp = ui.ctx().pixels_per_point();
        let snap = |v: f32| (v * ppp).round() / ppp;
        let bar_w_px = (r * 0.44 * ppp).round().max(2.0);
        let bar_h_px = (r * 1.65 * ppp).round().max(4.0);
        let gap_px = (r * 0.44 * ppp).round().max(2.0);
        let bar_w = bar_w_px / ppp;
        let bar_h = bar_h_px / ppp;
        let gap = gap_px / ppp;
        let cx = snap(center.x);
        let top = snap(center.y - bar_h * 0.5);
        let x0 = snap(cx - (bar_w * 2.0 + gap) * 0.5);
        let x1 = x0 + bar_w + gap;
        let left_bar = Rect::from_min_size(pos2(x0, top), vec2(bar_w, bar_h));
        let right_bar = Rect::from_min_size(pos2(x1, top), vec2(bar_w, bar_h));
        let cr = if bar_w_px >= 3.0 { 0.8 } else { 0.0 };
        ui.painter().rect_filled(left_bar, cr, color);
        ui.painter().rect_filled(right_bar, cr, color);
    } else {
        play_triangle(ui, center, r, color);
    }
}

pub fn play_triangle(ui: &Ui, center: Pos2, r: f32, color: Color32) {
    let pts = vec![
        center + vec2(-r * 0.6, -r),
        center + vec2(r * 1.0, 0.0),
        center + vec2(-r * 0.6, r),
    ];
    ui.painter().add(egui::Shape::convex_polygon(pts, color, egui::Stroke::NONE));
}

#[allow(dead_code)]
pub fn pause_bars(ui: &Ui, center: Pos2, r: f32, color: Color32) {
    let cx = center.x.round();
    let cy = center.y.round();
    let bar_w = (r * 0.38).round().max(2.0);
    let bar_h = (r * 1.60).round();
    let spacing = (r * 0.46).round().max(2.0);
    let half_span = spacing / 2.0 + bar_w / 2.0;
    ui.painter().rect_filled(Rect::from_center_size(pos2(cx - half_span, cy), vec2(bar_w, bar_h)), 1.0, color);
    ui.painter().rect_filled(Rect::from_center_size(pos2(cx + half_span, cy), vec2(bar_w, bar_h)), 1.0, color);
}

// ------------------------------------------------------------------ playing bars

/// The playing row's bars: three rounded bars rising and falling at their own slow
/// pace, settling low when paused. They tell the frame pacing they're on screen, so
/// they move at a steady rate instead of the page's slower one.
pub fn equalizer(ui: &Ui, rect: Rect, time: f64, playing: bool, color: Color32) {
    let ctx = ui.ctx();
    let on = theme::anim_bool(ctx, ui.scope_id().with("eq"), playing, 0.35);
    if on > 0.0 {
        let frame = ctx.cumulative_frame_nr();
        ctx.data_mut(|d| d.insert_temp(equalizer_id(), frame));
    }
    let px = ctx.pixels_per_point();
    let snap = |v: f32| (v * px).round() / px;
    let bar_w = snap((rect.width() * 0.22).max(2.0));
    let gap = snap(bar_w * 0.75);
    let total = bar_w * 3.0 + gap * 2.0;
    let left = snap(rect.center().x - total / 2.0);
    let t = time as f32;
    // Two slow waves per bar, so the motion doesn't visibly repeat.
    const WAVES: [(f32, f32, f32); 3] = [(4.1, 2.3, 0.0), (3.3, 5.2, 1.9), (4.7, 2.9, 3.7)];
    for (i, (a, b, off)) in WAVES.into_iter().enumerate() {
        let wave = 0.5 + 0.3 * (t * a + off).sin() + 0.2 * (t * b + off * 1.7).sin();
        let rest = [0.35, 0.6, 0.45][i];
        let amp = rest + (0.3 + 0.7 * wave.clamp(0.0, 1.0) - rest) * on;
        // The height stays fractional (and the rect unrounded): whole-pixel steps
        // read as stutter on bars this small.
        let h = (rect.height() * amp).max(bar_w);
        let x = left + i as f32 * (bar_w + gap);
        let bar = Rect::from_min_max(pos2(x, snap(rect.bottom()) - h), pos2(x + bar_w, snap(rect.bottom())));
        ui.painter().add(egui::epaint::RectShape::filled(bar, bar_w / 2.0, color).with_round_to_pixels(false));
    }
}

/// Last frame the playing bars were drawn on (frame pacing reads it).
pub fn equalizer_id() -> egui::Id {
    egui::Id::unique("equalizer_frame")
}

/// Whether the playing bars were on screen last frame.
pub fn equalizer_shown(ctx: &egui::Context) -> bool {
    let now = ctx.cumulative_frame_nr();
    ctx.data(|d| d.get_temp::<u64>(equalizer_id())).is_some_and(|f| f + 1 >= now)
}

pub struct RowOpts {
    pub number: Option<usize>,
    pub show_album: bool,
    pub current: bool,
    pub playing: bool,
    pub accent: Color32,
    pub time: f64,
    pub liked: bool,
    /// In a jam: who added the song.
    pub added_by: Option<String>,
    /// Choosing a match for the Spotify transfer: a click picks the song and its cover plays it.
    pub pick: bool,
    /// Selecting songs: a checkbox leads the row; `Some(true)` when this one is picked.
    pub selected: Option<bool>,
    /// The row's index in your own open playlist, so its menu can take it out.
    pub remove: Option<usize>,
    /// The row's index in the queue, so its menu can remove it from queue.
    pub queue_remove: Option<usize>,
    /// Queue rows: the length makes way for the remove ✕ while the row is hovered
    pub hide_duration_hover: bool,
    /// The row gives itself to a drag, so a held row reorders the queue (clicks still play).
    pub drag: bool,
}

pub const ROW_H: f32 = 56.0;

/// A long list of song rows: only the ones on screen are built; the rest is empty space
/// of the same height. `row(ui, i)` draws row `i`, under an id of its own so its hover
/// and menu state don't jump to another song as the list scrolls.
pub fn visible_rows(ui: &mut Ui, n: usize, mut row: impl FnMut(&mut Ui, usize)) {
    let h = ROW_H + ui.spacing().item_spacing.y;
    let top = ui.cursor().top();
    let clip = ui.clip_rect();
    let first = (((clip.top() - top) / h).floor().max(0.0) as usize).min(n);
    let last = ((((clip.bottom() - top) / h).ceil().max(0.0)) as usize + 1).clamp(first, n);
    ui.add_space(first as f32 * h);
    for i in first..last {
        ui.push_id(i, |ui| row(ui, i));
    }
    ui.add_space((n - last) as f32 * h);
}

/// Song row: cover (or index), title, artists, album, duration. Click plays.
pub fn track_row(ui: &mut Ui, t: &Track, o: &RowOpts, acts: &mut Vec<Action>) -> Response {
    let (rect, base) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return base;
    }
    // Picking: the cover (left 54 px) plays, the rest of the row picks.
    let show_heart = o.queue_remove.is_none() && !o.pick && rect.width() > 360.0;
    let heart_cx = if t.duration.is_some() { rect.right() - 90.0 } else { rect.right() - 50.0 };
    let hit_left = if o.pick && o.number.is_none() { rect.left() + 54.0 } else { rect.left() };
    let hit_right = if show_heart { heart_cx - 16.0 } else { rect.right() - 42.0 };
    let hit_rect = Rect::from_min_max(pos2(hit_left, rect.top()), pos2(hit_right, rect.bottom()));
    let resp = named(ui.interact(hit_rect, base.id.with("play"), Sense::click_and_drag()), &t.title).on_hover_cursor(egui::CursorIcon::PointingHand);
    if !o.drag && resp.drag_started() {
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("song-drag-payload"), Some(t.clone())));
    }
    let row_hovered = base.contains_pointer() && !pointer_in_chrome(ui.ctx());
    let h = theme::anim_bool(ui.ctx(), base.id.with("h"), row_hovered, 0.15);
    if h > 0.0 || o.current {
        let a = if o.current { 0.07 + 0.05 * h } else { 0.07 * h };
        ui.painter().rect_filled(rect, 8.0, theme::glass(a));
    }
    // While selecting, the cover only shows the song (clicks pick) and picked rows are tinted.
    let h = if o.selected.is_some() { 0.0 } else { h };
    if o.selected == Some(true) {
        ui.painter().rect_filled(rect, 8.0, theme::with_alpha(o.accent, 0.14));
    }
    if o.pick {
        let p = theme::anim_bool(ui.ctx(), base.id.with("p"), resp.hovered(), 0.12);
        if p > 0.0 {
            ui.painter().rect_stroke(rect, 8.0, egui::Stroke::new(1.5, theme::with_alpha(o.accent, p)), egui::StrokeKind::Inside);
        }
    }
    let mut x = rect.left() + 10.0;
    let cy = rect.center().y;
    if let Some(on) = o.selected {
        checkbox(ui, pos2(x + 9.0, cy), on);
        x += 30.0;
    }
    if let Some(n) = o.number {
        let slot = Rect::from_center_size(pos2(x + 12.0, cy), vec2(24.0, 24.0));
        if o.current {
            if h > 0.5 {
                play_pause_glyph(ui, slot.center(), 6.5, o.accent, o.playing);
            } else if o.playing {
                equalizer(ui, slot.shrink(4.0), o.time, true, o.accent);
            } else {
                play_pause_glyph(ui, slot.center(), 6.5, o.accent, false);
            }
        } else if h > 0.5 {
            play_triangle(ui, slot.center(), 6.0, theme::text());
        } else {
            ui.painter().text(slot.center(), Align2::CENTER_CENTER, n.to_string(), theme::regular(14.0), theme::text_dim());
        }
        x += 36.0;
    } else {
        let img = Rect::from_min_size(pos2(x, cy - 20.0), Vec2::splat(40.0));
        let tr = theme::thumb_radius();
        paint_cover(ui, img, &t.thumbs, tr, 1.0);
        if o.pick {
            let label = if o.current && o.playing { "Pause" } else { "Play" };
            let play = named(ui.interact(img, base.id.with("cover"), Sense::click()), label).on_hover_text(label).on_hover_cursor(egui::CursorIcon::PointingHand);
            if play.clicked() {
                acts.push(if o.current { Action::TogglePlay } else { Action::Play(vec![t.clone()], 0) });
            }
        }
        if o.current {
            ui.painter().rect_filled(img, tr, theme::shade(0.45_f32.max(0.5 * h)));
            let idle_a = 1.0 - h;
            if idle_a > 0.01 {
                if o.playing {
                    equalizer(ui, img.shrink(10.0), o.time, true, theme::with_alpha(Color32::WHITE, idle_a));
                } else {
                    play_pause_glyph(ui, img.center(), 7.5, theme::with_alpha(Color32::WHITE, idle_a), false);
                }
            }
            if h > 0.01 {
                play_pause_glyph(ui, img.center(), 7.5, theme::with_alpha(Color32::WHITE, h), o.playing);
            }
        } else if h > 0.0 {
            ui.painter().rect_filled(img, tr, theme::shade(0.5 * h));
            play_triangle(ui, img.center(), 7.0, theme::with_alpha(Color32::WHITE, h));
        }
        x += 54.0;
    }
    let dur_right = rect.right() - 36.0;
    let text_right = if show_heart {
        heart_cx - 20.0
    } else if o.queue_remove.is_some() && o.hide_duration_hover && base.contains_pointer() {
        rect.right() - 62.0
    } else if o.queue_remove.is_some() {
        dur_right - 38.0
    } else if t.duration.is_some() {
        dur_right - 40.0
    } else {
        dur_right - 6.0
    };
    let avail = (text_right - x).max(10.0);
    let wide = avail > 520.0;
    // Album rows (numbered) are just song name and plays; other rows are
    // title + artists, then album, then plays when there's room.
    let album_row = o.number.is_some();
    let (title_w, plays_x, album_x) = match (wide, o.show_album, t.plays) {
        (true, true, Some(_)) => (avail * 0.45, Some(x + avail * 0.82), Some(x + avail * 0.5)),
        (true, true, None) => (avail * 0.45, None, Some(x + avail * 0.5)),
        (true, false, Some(_)) => (avail * 0.78, Some(x + avail * 0.82), None),
        _ => (avail, None, None),
    };
    let plays = t.plays.map(|n| format!("{} plays", crate::backend::compact(n)));
    let title_col = if o.current { o.accent } else { theme::text() };
    let sub = match (album_row, &plays, plays_x) {
        (true, Some(p), None) => Some(p.clone()),
        (true, _, _) => None,
        (false, Some(p), None) => Some(format!("{} \u{2022} {p}", t.artist_line())),
        (false, _, _) => Some(t.artist_line()),
    };
    let sub = match (sub, &o.added_by) {
        (Some(s), Some(by)) if !s.is_empty() => Some(format!("{s} \u{2022} Added by {by}")),
        (_, Some(by)) => Some(format!("Added by {by}")),
        (sub, _) => sub,
    };
    let title_y = if sub.is_some() { cy - 18.0 } else { cy - 9.0 };
    text_at(ui, pos2(x, title_y), &t.title, theme::semibold(14.5), title_col, title_w);
    if let Some(sub) = &sub {
        linked_text(ui, pos2(x, cy + 2.0), sub, &t.artists, theme::regular(13.0), theme::text_dim(), title_w, acts);
    }
    if let (Some(px), Some(p)) = (plays_x, &plays) {
        ui.painter().text(pos2(px, cy), Align2::LEFT_CENTER, p, theme::regular(13.5), theme::text_dim());
    }
    if let (Some(ax), Some(album)) = (album_x, &t.album) {
        let w = plays_x.unwrap_or(text_right) - ax - 10.0;
        let g = galley(ui, &album.name, theme::regular(13.5), theme::text_dim(), w);
        let ar = Rect::from_min_size(pos2(ax, cy - 9.0), g.size());
        ui.painter().galley(ar.min, g, theme::text_dim());
        // Album name opens the album, like the artist names.
        if let Some(id) = &album.id {
            let r = named(ui.interact(ar, resp.id.with("album"), Sense::click()), &album.name);
            let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
            if r.hovered() {
                ui.painter().hline(ar.x_range(), ar.bottom() - 1.0, egui::Stroke::new(1.0, theme::text_dim()));
            }
            if r.clicked() {
                acts.push(Action::Open(Target::Album(id.clone())));
            }
        }
    }
    if show_heart {
        let heart_rect = Rect::from_center_size(pos2(heart_cx, cy), Vec2::splat(26.0));
        let label = if o.liked { "Remove from Liked Songs" } else { "Save to Liked Songs" };
        let hr = named(ui.interact(heart_rect, base.id.with("heart"), Sense::click()), label)
            .on_hover_text(label)
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let vis = if o.liked { 1.0 } else { h.max(if hr.hovered() { 1.0 } else { 0.0 }) };
        if vis > 0.02 {
            let glyph = if o.liked { super::glyphs::HEART_FILLED } else { super::glyphs::HEART };
            let col = if o.liked {
                o.accent
            } else if hr.hovered() {
                theme::text()
            } else {
                theme::with_alpha(theme::text_dim(), vis)
            };
            super::glyphs::draw(ui, heart_rect.center(), 14.0, glyph, col);
        }
        if hr.clicked() {
            acts.push(Action::Like(t.clone(), !o.liked));
        }
    }
    if let Some(d) = t.duration
        && !(o.hide_duration_hover && base.contains_pointer())
    {
        ui.painter().text(pos2(dur_right, cy), Align2::RIGHT_CENTER, super::fmt_time(d), theme::regular(13.0), theme::text_dim());
    }
    let more_rect = Rect::from_center_size(pos2(rect.right() - 18.0, cy), Vec2::splat(28.0));
    let more = more_button(ui, more_rect, base.id.with("more"), "Song options", h);
    egui::Popup::menu(&more).show(|ui| song_menu(ui, t, o.liked, o.remove, o.queue_remove, acts));
    // Right-click anywhere on the row opens the same menu.
    egui::Popup::context_menu(&resp).show(|ui| song_menu(ui, t, o.liked, o.remove, o.queue_remove, acts));
    resp
}

/// An 18 px tick box centred on `c`, white like a primary pill when ticked.
fn checkbox(ui: &Ui, c: Pos2, on: bool) {
    let r = Rect::from_center_size(c, Vec2::splat(18.0));
    if on {
        ui.painter().rect_filled(r, 5.0, theme::text());
        icon_at(ui, c, icon::CHECK, 13.0, theme::on_text());
    } else {
        ui.painter().rect_stroke(r, 5.0, egui::Stroke::new(1.5, theme::text_dim()), egui::StrokeKind::Inside);
    }
}

/// Section header with optional strapline/avatar and ‹ › scroll arrows.
/// Returns (scroll left, scroll right) clicks.
pub fn shelf_header(ui: &mut Ui, title: &str, strap: Option<&str>, strap_thumb: Option<&str>, arrows: bool) -> (bool, bool) {
    let mut res = (false, false);
    ui.add_space(34.0);
    ui.horizontal(|ui| {
        if let Some(url) = strap_thumb {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 20.0, theme::glass(0.1));
            paint_remote(ui, url, r, 20.0, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            ui.add_space(4.0);
        }
        ui.vertical(|ui| {
            if let Some(s) = strap {
                ui.label(egui::RichText::new(s.to_uppercase()).font(theme::semibold(11.5)).color(theme::text_dim()));
            }
            ui.label(egui::RichText::new(title).font(theme::bold(21.0)).color(theme::text()));
        });
        if arrows {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                res.1 = icon_button(ui, icon::CHEVRON_RIGHT, 18.0, &format!("Scroll {title} right"), false).clicked();
                res.0 = icon_button(ui, icon::CHEVRON_LEFT, 18.0, &format!("Scroll {title} left"), false).clicked();
            });
        }
    });
    ui.add_space(14.0);
    res
}

/// Aligned starts for complete viewport pages, with a full final page.
fn shelf_page_starts(count: usize, visible: usize) -> Vec<usize> {
    let visible = visible.max(1);
    let last = count.saturating_sub(visible);
    let mut starts = vec![0];
    let mut next = visible;
    while next < last {
        starts.push(next);
        next += visible;
    }
    if last > *starts.last().unwrap() {
        starts.push(last);
    }
    starts
}

fn shelf_page_target(starts: &[usize], step: f32, from: f32, nudge: i32) -> f32 {
    let next = if nudge > 0 {
        starts.iter().copied().find(|&start| start as f32 * step > from + 0.5).unwrap_or(*starts.last().unwrap())
    } else {
        starts.iter().copied().rev().find(|&start| (start as f32 * step) < from - 0.5).unwrap_or(starts[0])
    };
    next as f32 * step
}

/// Horizontal scroller that animates between aligned pages of cards or song columns.
pub fn h_scroll<R>(ui: &mut Ui, id: &str, nudge: i32, count: usize, item_width: f32, gap: f32, add: impl FnOnce(&mut Ui) -> R) -> (R, bool) {
    let sid = egui::Id::unique(("hscroll", id));
    let anim_id = sid.with("anim");
    // ScrollArea hashes its id_salt once more. Read that same ID, or left clicks
    // always appear to start from zero.
    let state_id = ui.make_persistent_id(egui::IdSalt::new(sid));
    let current = egui::scroll_area::State::load(ui.ctx(), state_id).map_or(0.0, |s| s.clamped_offset().x);
    let target_id = sid.with("target");
    let viewport_id = sid.with("viewport");
    let viewport = ui.ctx().data(|d| d.get_temp::<f32>(viewport_id)).unwrap_or_else(|| ui.available_width());
    let step = item_width + gap;
    let visible = ((viewport + gap) / step).floor().max(1.0) as usize;
    let starts = shelf_page_starts(count, visible);
    let last_start = *starts.last().unwrap();
    let mut reached_end = false;
    let mut target: Option<f32> = ui.ctx().data(|d| d.get_temp(target_id));
    if nudge != 0 {
        let t = shelf_page_target(&starts, step, target.unwrap_or(current), nudge);
        reached_end = nudge > 0 && count > visible && (t - last_start as f32 * step).abs() < 0.5;
        // Snap the animator to the real position, then glide to the target.
        ui.ctx().animate_value_with_time(anim_id, current, 0.0);
        target = Some(t);
        ui.ctx().data_mut(|d| d.insert_temp(target_id, t));
    }
    // If user touches or drags the shelf, immediately cancel any automated arrow glide
    if ui.input(|i| i.pointer.any_down() && (i.pointer.delta().x.abs() > 0.5 || i.pointer.is_decidedly_dragging())) {
        target = None;
        ui.ctx().data_mut(|d| d.remove::<f32>(target_id));
    }
    let mut area = egui::ScrollArea::horizontal()
        .id_salt(sid)
        .scroll_source(egui::scroll_area::ScrollSource {
            scroll_bar: false,
            drag: egui::scroll_area::DragScroll::Always,
            mouse_wheel: true,
        })
        .on_drag_cursor(egui::CursorIcon::Grabbing)
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
    if let Some(t) = target {
        let v = ui.ctx().animate_value_with_time(anim_id, t, 0.35 * theme::SPEED);
        area = area.horizontal_scroll_offset(v);
        if (v - t).abs() < 0.5 {
            ui.ctx().data_mut(|d| d.remove::<f32>(target_id));
        }
    }
    // Give the last page enough trailing room to land exactly on its first item.
    let content_width = (last_start as f32 * step + viewport).max(count as f32 * step - gap);
    let out = area.show(ui, |ui| ui.horizontal_top(|ui| {
        ui.set_min_width(content_width);
        add(ui)
    }).inner);
    ui.ctx().data_mut(|d| d.insert_temp(viewport_id, out.inner_rect.width()));
    (out.inner, reached_end)
}

/// The skeleton's light band sweeping across `r`, for anything still loading.
pub fn shimmer_band(ui: &Ui, r: Rect, radius: f32, time: f64) {
    let phase = ((time * 0.8) % 1.6) as f32 - 0.3;
    let x = r.left() + (r.width() + 400.0) * phase - 200.0;
    let band = Rect::from_min_max(pos2((x - 120.0).max(r.left()), r.top()), pos2((x + 120.0).min(r.right()), r.bottom()));
    if band.width() > 0.0 {
        ui.painter().rect_filled(band, radius, theme::glass(0.04));
    }
}

/// Paint a remote image into `rect`: the skeleton's shimmer while it downloads (not
/// egui's spinner), then a quick fade-in. One already loaded just shows.
pub fn paint_remote(ui: &Ui, url: &str, rect: Rect, radius: f32, uv: Rect, tint: Color32) {
    paint_remote_cornered(ui, url, rect, CornerRadius::same(radius as u8), uv, tint);
}

/// [`paint_remote`] with each corner's own radius.
pub fn paint_remote_cornered(ui: &Ui, url: &str, rect: Rect, corners: CornerRadius, uv: Rect, tint: Color32) {
    const FADE: f64 = 0.22;
    let ctx = ui.ctx();
    let now = ctx.input(|i| i.time);
    let id = egui::Id::unique(("img-fade", url));
    match egui::Image::new(url).load_for_size(ctx, rect.size()) {
        Ok(egui::load::TexturePoll::Ready { texture }) => {
            // Fade only what was seen loading; Some(None) = waiting, Some(Some(t)) = fading since t.
            let a = match ctx.data(|d| d.get_temp::<Option<f64>>(id)) {
                Some(Some(t0)) if now - t0 < FADE => ((now - t0) / FADE) as f32,
                Some(None) => {
                    ctx.data_mut(|d| d.insert_temp(id, Some(now)));
                    0.0
                }
                _ => 1.0,
            };
            if a < 1.0 {
                ctx.request_repaint();
            }
            egui::Image::from_texture(texture).uv(uv).corner_radius(corners).tint(tint.gamma_multiply(theme::ease_out(a))).paint_at(ui, rect);
        }
        Ok(egui::load::TexturePoll::Pending { .. }) => {
            ctx.data_mut(|d| d.insert_temp::<Option<f64>>(id, None));
            shimmer_band(ui, rect, f32::from(corners.nw), now);
            ctx.request_repaint_after(std::time::Duration::from_millis(66));
        }
        // A failed image keeps its plain placeholder.
        Err(_) => {}
    }
}

/// The newest decoded frame of a motion sleeve, uploaded by the player.
pub struct MotionSprite {
    pub id: egui::TextureId,
    pub size: Vec2,
}

/// Paint a motion frame into `rect`, centre-cropped like the still sleeve it replaces.
pub fn paint_motion(ui: &Ui, rect: Rect, radius: f32, s: &MotionSprite) {
    if !ui.is_rect_visible(rect) || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let tex_aspect = s.size.x / s.size.y;
    let rect_aspect = rect.width() / rect.height();
    let uv = if rect_aspect > tex_aspect {
        Rect::from_center_size(pos2(0.5, 0.5), vec2(1.0, tex_aspect / rect_aspect))
    } else {
        Rect::from_center_size(pos2(0.5, 0.5), vec2(rect_aspect / tex_aspect, 1.0))
    };
    let shape = egui::epaint::RectShape::filled(rect, CornerRadius::same(radius as u8), Color32::WHITE)
        .with_texture(s.id, uv);
    ui.painter().add(shape);
}

/// Song rows still on their way, at the end of a list that's coming in.
pub fn skeleton_rows(ui: &mut Ui, time: f64, rows: usize) {
    for _ in 0..rows {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::hover());
        if !ui.is_rect_visible(r) {
            continue;
        }
        let cy = r.center().y;
        for (b, radius) in [
            (Rect::from_min_size(pos2(r.left() + 10.0, cy - 20.0), Vec2::splat(40.0)), theme::thumb_radius()),
            (Rect::from_min_size(pos2(r.left() + 64.0, cy - 13.0), vec2((r.width() * 0.3).min(260.0), 11.0)), 4.0),
            (Rect::from_min_size(pos2(r.left() + 64.0, cy + 4.0), vec2((r.width() * 0.18).min(160.0), 9.0)), 4.0),
        ] {
            ui.painter().rect_filled(b, radius, theme::glass(0.06));
            shimmer_band(ui, b, radius, time);
        }
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(66));
    }
}

/// Shimmering placeholder blocks while a page loads.
pub fn skeleton(ui: &mut Ui, time: f64, rows: usize, card: f32) {
    let shimmer = |ui: &Ui, r: Rect, radius: f32| {
        ui.painter().rect_filled(r, radius, theme::glass(0.06));
        shimmer_band(ui, r, radius, time);
    };
    let top = ui.cursor().top();
    for _ in 0..rows {
        ui.add_space(26.0);
        let (t, _) = ui.allocate_exact_size(vec2(220.0, 26.0), Sense::hover());
        shimmer(ui, t, 6.0);
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            for _ in 0..8 {
                let (r, _) = ui.allocate_exact_size(vec2(card, card + 50.0), Sense::hover());
                shimmer(ui, Rect::from_min_size(r.min, Vec2::splat(card)), 8.0);
                shimmer(ui, Rect::from_min_size(r.min + vec2(0.0, card + 12.0), vec2(card * 0.8, 12.0)), 4.0);
                shimmer(ui, Rect::from_min_size(r.min + vec2(0.0, card + 32.0), vec2(card * 0.5, 10.0)), 4.0);
            }
        });
    }
    // The shimmer needs frames only while it's on screen, and 15 fps is plenty.
    if ui.is_rect_visible(Rect::from_x_y_ranges(ui.max_rect().x_range(), top..=ui.cursor().top())) {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(66));
    }
}

/// Rect for a vertical scrollbar that stops cleanly above `bar_pad` while
/// allowing the ScrollArea content to keep scrolling behind the frosted player bar.
pub fn scroll_bar_rect_above_bar(ui: &Ui, bar_pad: f32) -> Rect {
    let r = ui.available_rect_before_wrap();
    Rect::from_min_max(r.min, pos2(r.right(), (r.bottom() - bar_pad).max(r.top() + 40.0)))
}

/// Rect for a vertical scrollbar between `top_pad` (below the top bar) and `bar_pad`
/// (above the player bar), with a stable right edge that never jumps to the window border.
pub fn scroll_bar_rect_between(ui: &Ui, top_pad: f32, bar_pad: f32) -> Rect {
    let r = ui.available_rect_before_wrap();
    let top = (r.top() + top_pad).min(r.bottom());
    let right = r.right().min(ui.ctx().content_rect().right() - 28.0);
    Rect::from_min_max(pos2(r.left(), top), pos2(right, (r.bottom() - bar_pad).max(top + 40.0)))
}

#[cfg(test)]
mod shelf_scroll_tests {
    use super::{shelf_page_starts, shelf_page_target};

    #[test]
    fn arrows_visit_aligned_pages_in_both_directions() {
        let pages = shelf_page_starts(14, 5);
        assert_eq!(pages, [0, 5, 9]);
        let mut target = 0.0;
        for direction in [1, 1, -1] {
            target = shelf_page_target(&pages, 198.0, target, direction);
        }
        assert_eq!(target, 5.0 * 198.0);
        assert_eq!(shelf_page_target(&pages, 198.0, 0.0, -1), 0.0);
    }

    #[test]
    fn short_final_page_is_filled_without_overscrolling() {
        assert_eq!(shelf_page_starts(4, 3), [0, 1]);
        assert_eq!(shelf_page_starts(3, 3), [0]);
        assert_eq!(shelf_page_starts(1, 3), [0]);
        // The old last page is between new page starts after more picks arrive.
        assert_eq!(shelf_page_target(&shelf_page_starts(11, 3), 436.0, 2.0 * 436.0, 1), 3.0 * 436.0);
    }
}
