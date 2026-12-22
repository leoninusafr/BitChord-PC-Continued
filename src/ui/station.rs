//! Stations (see `crate::radio`): their page, their part of the sidebar, and keeping the
//! queue going with them.

use egui::{Align2, Color32, Pos2, Rect, RichText, Sense, Ui, Vec2, pos2, vec2};

use super::pages::{CircleGlyph, Rows, circle_action};
use super::shell::RAIL_W;
use super::widgets::{self, icon_at, named, paint_cover, pill, text_at};
use super::{Action, App, Page};
use crate::backend::Req;
use crate::model::Track;
use crate::radio::Station;
use crate::theme::{self, icon};

/// The song search on a station's page.
pub(super) struct Search {
    station: String,
    text: String,
    /// The query last asked for, and whether its answer is still to come.
    asked: String,
    waiting: bool,
    typed_at: f64,
    focus: bool,
    results: Vec<Track>,
}

impl Search {
    fn new(station: &str) -> Self {
        Self { station: station.to_owned(), text: String::new(), asked: String::new(), waiting: false, typed_at: 0.0, focus: true, results: Vec::new() }
    }

    pub(super) fn answered(&mut self, query: String, tracks: Vec<Track>) {
        if query == self.asked {
            self.results = tracks;
            self.waiting = false;
        }
    }
}

/// A song as Spotify lists it. Only YouTube Music has radios, so it's looked up there first.
pub(super) fn from_spotify(t: &Track) -> bool {
    t.id.starts_with("sp:") || t.id.starts_with("spotify:")
}

impl App {
    /// Find a Spotify song on YouTube Music, then do `then` with it.
    pub(super) fn find_then(&mut self, t: Track, then: impl FnOnce(Track) -> Action + Send + 'static) {
        let song = crate::transfer::spotify::Track {
            name: t.title.clone(),
            artists: t.artists.iter().map(|a| a.name.clone()).collect(),
            local: false,
            art: t.thumbs.first().map(|th| th.url.clone()),
            duration: t.duration,
            uri: None,
        };
        let (api, b, actions) = (self.backend.api(), self.backend.clone(), self.bg_actions.clone());
        self.backend.spawn(async move {
            let next = match crate::transfer::match_spotify_track(&api, &song).await {
                Some(hit) => then(hit),
                None => Action::Toast(format!("\"{}\" isn't on YouTube Music", song.name)),
            };
            actions.lock().unwrap().push(next);
            b.wake();
        });
    }

    pub(super) fn save_stations(&self) {
        crate::radio::save_all(self.backend.data_dir(), &self.stations);
    }

    pub(super) fn new_station(&mut self, seed: Track, history: Vec<Track>) {
        let station = Station::new(seed, history);
        let id = station.id.clone();
        self.stations.insert(0, station);
        crate::radio::pick_colors(&mut self.stations);
        self.save_stations();
        // One song is a start: the next thing to do is add a few more.
        self.station_search = Some(Search::new(&id));
        self.go(Page::Radio(id));
    }

    /// Save the autoplay that's running: based on the song it started from and the ones
    /// liked since. It goes on playing as that station.
    pub(super) fn save_autoplay(&mut self) {
        let Some(cur) = self.queue.index else { return };
        let from = self.queue.radio_start.map_or(cur, |r| r.saturating_sub(1)).min(cur);
        let played: Vec<Track> = self.queue.tracks[from..=cur].to_vec();
        let Some((seed, rest)) = played.split_first() else { return };
        let (liked, rest): (Vec<Track>, Vec<Track>) = rest.iter().rev().cloned().partition(|t| self.liked.contains(&t.id));
        self.new_station(seed.clone(), rest);
        let station = &mut self.stations[0];
        for t in liked.into_iter().take(4) {
            station.add_seed(t);
        }
        self.active_station = Some(station.id.clone());
        self.queue_source = None;
        self.save_stations();
    }

    /// Ask for a station's next songs; `start`: play it from there.
    pub(super) fn request_station(&mut self, id: &str, start: bool) {
        let Some(s) = self.stations.iter().find(|s| s.id == id).cloned() else { return };
        self.station_asks += 1;
        self.station_pending = Some((s.id, start, self.station_asks));
        let queued = if start { Default::default() } else { self.queue.tracks.iter().map(|t| t.id.clone()).collect() };
        let recent = s.history.into_iter().map(|t| t.id).collect();
        self.backend.request(Req::Station { ask: self.station_asks, seeds: s.seeds, blocked: s.blocked_ids, queued, recent, start });
    }

    /// The station was steered: what it had picked goes (but for the next song, which may be
    /// loading already) and it picks again.
    pub(super) fn repick(&mut self, id: &str) {
        if self.active_station.as_deref() != Some(id) || self.jam.guest() {
            return;
        }
        let Some(cur) = self.queue.index else { return };
        let mut i = 0;
        let picked = &self.station_picked;
        self.queue.tracks.retain(|t| {
            i += 1;
            i <= cur + 2 || !picked.contains(&t.id)
        });
        self.request_station(id, false);
    }

    pub(super) fn station_in(&mut self, ask: u64, mut tracks: Vec<Track>) {
        // Something else was asked to play meanwhile, or this station was steered again.
        let Some((id, start, _)) = self.station_pending.take_if(|(_, _, n)| *n == ask) else { return };
        log::info!("station: {} songs{}", tracks.len(), if start { " to start with" } else { " more" });
        tracks.retain(|t| !self.is_track_blocked(t));
        if start {
            if tracks.is_empty() {
                self.toast("Couldn't find songs for this station. Check your connection and try again.");
                return;
            }
            if let Some(i) = self.stations.iter().position(|s| s.id == id) {
                self.stations[..=i].rotate_right(1);
            }
            self.queue_source = None;
            self.station_picked = tracks.iter().map(|t| t.id.clone()).collect();
            self.play_from(tracks, 0, None, Some(id));
            return;
        }
        let was_at_end = self.queue.at_end();
        let have: std::collections::HashSet<String> = self.queue.tracks.iter().map(|t| t.id.clone()).collect();
        tracks.retain(|t| !have.contains(&t.id));
        self.station_picked.extend(tracks.iter().map(|t| t.id.clone()));
        self.queue.tracks.extend(tracks);
        if was_at_end && !self.queue.at_end() && !self.buffering && !self.playing() && self.resume_at.is_none() {
            // The last song ended while these were on their way.
            self.next();
        } else if !self.buffering {
            self.prefetch_next();
        }
    }
}

// ---------------------------------------------------------------------- page

pub(super) fn page(app: &mut App, ui: &mut Ui, id: &str, now: f64) {
    let Some(s) = app.stations.iter().find(|s| s.id == id).cloned() else {
        ui.add_space(40.0);
        ui.label(RichText::new("This station was deleted").font(theme::semibold(16.0)).color(theme::text_dim()));
        return;
    };
    heading(app, ui, &s);
    deck(app, ui, &s);
    ui.add_space(10.0);
    // Needed now and then, so folded away; one at a time.
    let tuning = app.station_search.as_ref().is_some_and(|x| x.station == s.id);
    let open_id = egui::Id::unique(("station-played", &s.id));
    let looking_back = !tuning && !s.history.is_empty() && ui.data(|d| d.get_temp::<bool>(open_id).unwrap_or(false));
    let n = if s.history.is_empty() { 1.0 } else { 2.0 };
    // Under the two steering buttons, on the same grid.
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
    let left = row.center().x - (n * BUTTON_W + (n - 1.0) * BUTTON_GAP) / 2.0;
    let slot = |i: f32| Rect::from_min_size(pos2(left + i * (BUTTON_W + BUTTON_GAP), row.top()), vec2(BUTTON_W, 38.0));
    let shaped = format!("Shaped by {} song{}", s.seeds.len(), if s.seeds.len() == 1 { "" } else { "s" });
    if fold(ui, slot(0.0), "tune", &shaped, tuning).on_hover_text("See, add or remove the songs that set this station's sound").clicked() {
        app.station_search = (!tuning).then(|| Search::new(&s.id));
    }
    let mut opened = false;
    if n > 1.0 && fold(ui, slot(1.0), "played", "Played before", looking_back).on_hover_text("What this station has played").clicked() {
        app.station_search = None;
        ui.data_mut(|d| d.insert_temp(open_id, !looking_back));
        opened = !looking_back;
    }
    ui.add_space(22.0);
    if opened {
        ui.scroll_to_rect(Rect::from_min_size(ui.cursor().min, vec2(10.0, 260.0)), Some(egui::Align::BOTTOM));
    }
    if tuning {
        shaped_by(app, ui, &s, now);
    } else if looking_back {
        played(app, ui, &s, now);
    }
}

/// The buttons under the record.
const BUTTON_W: f32 = 176.0;
const BUTTON_GAP: f32 = 10.0;

/// A button that folds something out below it, with an arrow that says so.
fn fold(ui: &Ui, rect: Rect, key: &str, label: &str, open: bool) -> egui::Response {
    let resp = named(ui.interact(rect, ui.scope_id().with(("fold", key)), Sense::click()), label).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || open, 0.15);
    ui.painter().rect_filled(rect, rect.height() / 2.0, theme::glass(0.07 + 0.08 * h));
    let color = theme::lerp_color(theme::text_dim(), theme::text(), h);
    let g = widgets::galley(ui, label, theme::semibold(13.5), color, rect.width() - 44.0);
    let x = rect.center().x - (g.size().x + 20.0) / 2.0;
    let end = x + g.size().x + 13.0;
    ui.painter().galley(pos2(x, rect.center().y - g.size().y / 2.0), g, color);
    icon_at(ui, pos2(end, rect.center().y), if open { icon::CHEVRON_UP } else { icon::CHEVRON_DOWN }, 14.0, color);
    resp
}

/// A station's own picture: a record in colours of its own, rather than one song's cover.
pub(super) fn emblem(ui: &Ui, c: Pos2, r: f32, s: &Station, angle: f32) {
    const COLORS: [[[u8; 3]; 3]; crate::radio::COLORS as usize] = [
        [[255, 94, 98], [255, 175, 64], [148, 48, 160]],
        [[38, 208, 206], [44, 92, 220], [128, 240, 170]],
        [[170, 90, 255], [255, 88, 170], [70, 60, 200]],
        [[255, 200, 60], [240, 90, 60], [255, 236, 150]],
        [[60, 214, 120], [16, 120, 130], [210, 240, 90]],
        [[90, 170, 255], [170, 110, 255], [120, 235, 255]],
        [[255, 120, 180], [255, 190, 150], [190, 60, 130]],
        [[250, 130, 60], [120, 40, 90], [255, 210, 120]],
        [[120, 230, 220], [240, 150, 220], [90, 120, 240]],
        [[230, 60, 90], [60, 50, 140], [255, 140, 110]],
    ];
    let look = s.colors.unwrap_or_default() as usize;
    let colors = COLORS[look % COLORS.len()].map(|[r, g, b]| Color32::from_rgb(r, g, b));
    let tilt = angle + look as f32 * 1.1;
    let p = ui.painter();
    // The colours sweep round it like light on vinyl.
    const N: u32 = 60;
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(c, theme::lerp_color(colors[0], colors[1], 0.5));
    for i in 0..=N {
        let at = i as f32 / N as f32;
        let (k, f) = ((at * 3.0) as usize % 3, (at * 3.0).fract());
        mesh.colored_vertex(c + Vec2::angled(at * std::f32::consts::TAU + tilt) * (r - 0.5), theme::lerp_color(colors[k], colors[(k + 1) % 3], smooth(0.0, 1.0, f)));
        if i > 0 {
            mesh.add_triangle(0, i, i + 1);
        }
    }
    p.add(egui::Shape::mesh(mesh));
    // Over the mesh's hard edge, then the grooves and the hub.
    let line = (r * 0.022).clamp(0.8, 2.4);
    p.circle_stroke(c, r - 0.5, egui::Stroke::new(line.max(1.2), theme::lerp_color(colors[1], Color32::BLACK, 0.45)));
    for g in [0.84, 0.69, 0.54] {
        p.circle_stroke(c, r * g, egui::Stroke::new(line, Color32::from_black_alpha(46)));
    }
    p.circle_filled(c, r * 0.34, Color32::from_rgb(18, 17, 22));
    p.circle_filled(c, r * 0.09, Color32::from_white_alpha(225));
}

fn smooth(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn heading(app: &mut App, ui: &mut Ui, s: &Station) {
    ui.add_space(22.0);
    if app.station_rename.as_ref().is_some_and(|(id, _)| *id == s.id) {
        rename(app, ui, &s.id);
    } else {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            let g = widgets::galley(ui, &s.name, theme::bold(40.0), theme::text(), (ui.available_width() - 60.0).max(80.0));
            ui.label(g);
            let more = circle_action(ui, CircleGlyph::More, "More", false);
            egui::Popup::menu(&more).show(|ui| {
                ui.set_width(190.0);
                menu(app, ui, s);
            });
        });
    }
    let about = format!("In the style of {}. Never the same set twice.", s.sounds_like());
    ui.label(widgets::galley_wrapped(ui, &about, theme::regular(14.5), theme::text_dim(), ui.available_width().min(620.0), 2));
}

/// Where the deck puts the songs: the one playing is 0, the next ones 1, 2, …, and the
/// ones before -1, -2, …. Defined in between too, so a song rolls from place to place.
struct Lane {
    center: Pos2,
    /// The record's radius, and that of the orbit around it.
    r: f32,
    orbit: f32,
    half_w: f32,
}

const MOON: f32 = 23.0;

impl Lane {
    /// Centre, radius and opacity of place `k`.
    fn at(&self, k: f32) -> (Pos2, f32, f32) {
        const SHRINK: f32 = 0.84;
        let (d, r1) = (k.abs(), self.r * 0.44);
        let x1 = self.orbit + MOON + 26.0 + r1;
        let (x, r) = if d < 1.0 {
            (x1 * d, self.r + (r1 - self.r) * d)
        } else {
            let q = SHRINK.powf(d - 1.0);
            (x1 + 2.35 * r1 * (1.0 - q) / (1.0 - SHRINK), r1 * q)
        };
        let edge = smooth(self.half_w, self.half_w * 0.6, x);
        // What has played recedes.
        let past = 1.0 - 0.55 * (-k).clamp(0.0, 1.0);
        (self.center + vec2(x * k.signum(), 0.0), r, edge * past)
    }
}

/// The deck: the song playing as a record, the songs that shape the station circling and
/// feeding it, what comes next rolling in from the right out of records still blank, and
/// what has played rolling off to the left.
fn deck(app: &mut App, ui: &mut Ui, s: &Station) {
    let width = ui.available_width();
    // The buttons under it stay in view on a small window too.
    let room = ui.clip_rect().height() - app.bar_height() - 52.0 - 104.0 - 170.0;
    let r = (width * 0.115).min(room / 2.0 - 46.0 - MOON).clamp(60.0, 128.0);
    let orbit = r + 46.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, 2.0 * (orbit + MOON) + 156.0), Sense::hover());
    let lane = Lane { center: pos2(rect.center().x, rect.top() + 20.0 + orbit + MOON), r, orbit, half_w: width / 2.0 };
    let on_air = app.active_station.as_ref() == Some(&s.id) && app.current().is_some();
    let playing = on_air && (app.playing() || app.buffering);
    let loading = app.station_pending.as_ref().is_some_and(|(id, start, _)| *id == s.id && *start);
    let ctx = ui.ctx().clone();
    let accent = app.accent_color();

    // Motion runs up and down with the music, like a platter.
    let id = egui::Id::unique(("station-deck", &s.id));
    // At rest while the window is in the background: a game has better use for the time.
    let run = if widgets::watched(&ctx) { theme::anim_bool(&ctx, id.with("run"), playing, 0.9) } else { 0.0 };
    let (mut turn, mut beat) = ctx.data(|d| d.get_temp::<(f32, f32)>(id)).unwrap_or((0.0, 0.0));
    if ui.is_rect_visible(rect) && (run > 0.0 || loading) {
        let dt = ctx.input(|i| i.stable_dt).min(0.1);
        let bpm = app.audio.status.bpm();
        turn = (turn + dt * run.max(if loading { 0.6 } else { 0.0 })) % 10_000.0;
        // A ring every other beat; a calm pace until the tempo is known.
        beat = (beat + dt * run * if bpm > 0.0 { bpm } else { 60.0 } / 120.0) % 1.0;
        ctx.data_mut(|d| d.insert_temp(id, (turn, beat)));
        // Slow enough to look smooth at half the usual rate.
        ctx.request_repaint_after(std::time::Duration::from_millis(33));
    }

    let p = ui.painter().clone();
    let c = lane.center;
    for i in 0..3 {
        let f = (beat + i as f32 / 3.0) % 1.0;
        p.circle_stroke(c, r + 8.0 + f * (orbit * 0.75), egui::Stroke::new(1.5, theme::with_alpha(accent, 0.34 * run * (1.0 - f) * smooth(0.0, 0.15, f))));
    }
    p.circle_stroke(c, orbit, egui::Stroke::new(1.0, theme::glass(0.13)));

    // The songs on the lane: the queue once the station plays, else what it played last time.
    let (queue, place): (&[Track], usize) = if on_air { (&app.queue.tracks, app.queue.index.unwrap_or(0)) } else { (&s.seeds[..1], 0) };
    let mut songs: Vec<Track> = s.history.iter().filter(|h| !queue[..=place.min(queue.len() - 1)].iter().any(|q| q.id == h.id)).take(9).cloned().collect();
    songs.reverse();
    // Where the queue starts among them.
    let first = songs.len();
    songs.extend_from_slice(queue);
    let at = first + place;
    // Rolls to the next place when the song changes; a longer way (or pressing play) cuts.
    let key = id.with(("roll", on_air));
    let slid = theme::anim(&ctx, key, place as f32, 0.55);
    let off = if (slid - place as f32).abs() <= 1.01 { place as f32 - slid } else { 0.0 };
    let off = off.signum() * smooth(0.0, 1.0, off.abs());

    // Far ones first, so the record lies on top.
    let mut places: Vec<i32> = (-9..=11).collect();
    places.sort_by_key(|k| std::cmp::Reverse(k.abs()));
    for k in places {
        let (pos, radius, alpha) = lane.at(k as f32 + off);
        if alpha < 0.02 {
            continue;
        }
        let i = at as i32 + k;
        let Some(t) = usize::try_from(i).ok().and_then(|i| songs.get(i)) else {
            // Not picked yet: the station decides when it gets there.
            if k > 0 {
                p.circle_filled(pos, radius, theme::glass(0.05 * alpha));
                p.circle_stroke(pos, radius, egui::Stroke::new(1.0, theme::glass(0.17 * alpha)));
                p.circle_filled(pos, radius * 0.12, theme::glass(0.17 * alpha));
            }
            continue;
        };
        let near = (1.0 - (k as f32 + off).abs()).clamp(0.0, 1.0);
        if near > 0.0 {
            // The record's black rim and its grooves.
            let rim = radius + 9.0 * near;
            p.circle_filled(pos, rim, Color32::from_black_alpha((190.0 * near) as u8));
            for g in [3.0, 6.0] {
                p.circle_stroke(pos, radius + g * near, egui::Stroke::new(0.7, Color32::from_white_alpha((34.0 * near) as u8)));
            }
        }
        // Everything ahead rolls in, so it turns with its place on the lane.
        let angle = turn * 0.55 * near + (k as f32 + off) * 0.7 * (1.0 - near);
        if k == 0 && !on_air {
            // Which song it opens with isn't decided yet.
            emblem(ui, pos, radius, s, turn * 0.55);
        } else {
            widgets::paint_disc(ui, id.with(("song", &t.id)), pos, radius, &t.thumbs, angle, Color32::WHITE.gamma_multiply(alpha), if k.abs() <= 1 { 544 } else { 120 });
            p.circle_filled(pos, radius * 0.075, Color32::from_black_alpha((170.0 * alpha) as u8));
            p.circle_stroke(pos, radius * 0.075, egui::Stroke::new(1.0, Color32::from_white_alpha((70.0 * alpha) as u8)));
        }
        if k == 0 {
            continue;
        }
        let resp = named(ui.interact(Rect::from_center_size(pos, Vec2::splat(radius * 1.8)), id.with(("place", k)), Sense::click()), &t.title)
            .on_hover_text(format!("{}\n{}", t.title, t.artist_line()))
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.hovered() {
            p.circle_filled(pos, radius, Color32::from_black_alpha(110));
            widgets::play_triangle(ui, pos, (radius * 0.3).min(10.0), Color32::WHITE);
        }
        if resp.clicked() {
            app.actions.push(if on_air && i as usize >= first { Action::QueueJump(i as usize - first) } else { Action::Play(vec![t.clone()], 0) });
        }
        if k == 1 && width > 640.0 {
            let a = alpha * (1.0 - off.abs() * 2.0).clamp(0.0, 1.0);
            let w = radius * 2.0 + 44.0;
            let y = pos.y + radius + 12.0;
            p.text(pos2(pos.x, y), Align2::CENTER_TOP, "Up next", theme::regular(12.0), theme::with_alpha(theme::text_dim(), a));
            let color = theme::with_alpha(theme::text(), a);
            let g = widgets::galley(ui, &t.title, theme::semibold(13.0), color, w);
            p.galley(pos2(pos.x - g.size().x / 2.0, y + 16.0), g, color);
        }
    }

    // The songs that shape it, circling. A spark runs from each into the record.
    // A new one flies out of the record into its place, and the others make room.
    let moons: Vec<&Track> = s.seeds.iter().rev().take(10).rev().collect();
    let known: Option<Vec<String>> = ctx.data(|d| d.get_temp(id.with("moons")));
    ctx.data_mut(|d| d.insert_temp(id.with("moons"), moons.iter().map(|t| t.id.clone()).collect::<Vec<_>>()));
    for (i, t) in moons.iter().enumerate() {
        let share = theme::anim(&ctx, id.with(("moon-share", &t.id)), i as f32 / moons.len() as f32, 0.5);
        let a = (turn * 0.016 + share) * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2 + 0.6;
        let dir = vec2(a.cos(), a.sin());
        let new = known.as_ref().is_some_and(|k| !k.contains(&t.id));
        let out = theme::ease_out(theme::anim_bool(&ctx, id.with(("moon", &t.id)), !new, 0.7));
        if new {
            ctx.request_repaint();
        }
        let pos = c + dir * (orbit * out);
        let grow = 0.4 + 0.6 * out;
        if run > 0.0 {
            let f = (turn * 0.45 + share) % 1.0;
            let from = orbit - MOON;
            p.circle_filled(c + dir * (from + (r + 6.0 - from) * f), 2.2, theme::with_alpha(accent, run * (1.0 - f * 0.5)));
        }
        let resp = named(ui.interact(Rect::from_center_size(pos, Vec2::splat(MOON * 2.0)), id.with(("moon-hit", &t.id)), Sense::click()), &t.title)
            .on_hover_text(format!("{}\n{}", t.title, t.artist_line()))
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(&ctx, resp.id.with("h"), resp.hovered(), 0.15);
        let m = MOON * grow * (1.0 + 0.14 * h);
        p.circle_filled(pos, m + 2.0, theme::panel(1.0));
        p.circle_stroke(pos, m + 1.5, egui::Stroke::new(2.0, accent));
        widgets::paint_disc(ui, id.with(("moon-art", &t.id)), pos, m, &t.thumbs, 0.0, Color32::WHITE, 120);
        if resp.clicked() {
            app.actions.push(Action::Play(vec![(*t).clone()], 0));
        }
    }

    // The record itself plays and pauses.
    let name = if loading { "Loading" } else if playing { "Pause" } else { "Play" };
    let hub = named(ui.interact(Rect::from_center_size(c, Vec2::splat(r * 1.5)), id.with("hub"), Sense::click()), name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let show = theme::anim_bool(&ctx, id.with("hub-show"), !playing || hub.hovered(), 0.18);
    if show > 0.01 {
        let b = 34.0 + 2.0 * theme::anim_bool(&ctx, id.with("hub-h"), hub.hovered(), 0.15);
        p.circle_filled(c, b, theme::with_alpha(Color32::WHITE, 0.95 * show));
        if loading {
            let pts = (0..=16).map(|i| c + Vec2::angled(turn * 7.0 + i as f32 * 0.26) * 13.0).collect();
            p.add(egui::Shape::line(pts, egui::Stroke::new(2.5, Color32::from_gray(15))));
        } else {
            widgets::play_pause_glyph(ui, c, 12.0, theme::with_alpha(Color32::from_gray(12), show), playing);
        }
    }
    if hub.clicked() && !loading {
        app.actions.push(if on_air { Action::TogglePlay } else { Action::PlayStation(s.id.clone()) });
    }

    // Under it: what this is, and the two ways to steer.
    let y = c.y + orbit + MOON + 20.0;
    let text_w = (width - 40.0).min(520.0);
    let line = |text: &str, y: f32, font: egui::FontId, color: Color32| {
        let g = widgets::galley(ui, text, font, color, text_w);
        ui.painter().galley(pos2(c.x - g.size().x / 2.0, y), g, color);
    };
    let Some(cur) = songs.get(at).filter(|_| on_air).cloned() else {
        line(if loading { "Picking songs…" } else { "Press play and see where it goes" }, y, theme::bold(20.0), theme::text());
        line("It picks new songs as it plays, for as long as you listen.", y + 30.0, theme::regular(13.5), theme::text_dim());
        return;
    };
    line(&cur.title, y, theme::bold(20.0), theme::text());
    line(&cur.artist_line(), y + 28.0, theme::regular(14.0), theme::text_dim());
    let bar = Rect::from_center_size(pos2(c.x, y + 78.0), vec2(2.0 * BUTTON_W + BUTTON_GAP, 38.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = BUTTON_GAP;
        if s.is_seed(&cur.id) {
            ui.add_space(60.0 + BUTTON_W - 160.0);
            icon_at(ui, ui.cursor().left_center() + vec2(8.0, 0.0), icon::CHECK, 16.0, accent);
            ui.add_space(24.0);
            ui.label(RichText::new("This song shapes the station").font(theme::semibold(13.5)).color(theme::text_dim()));
        } else {
            if widgets::pill_min_w(ui, "Not for me", Some(icon::THUMBS_DOWN), false, BUTTON_W).on_hover_text("Skip it and never play it here again").clicked() {
                app.actions.push(Action::StationBlock(s.id.clone(), cur.id.clone()));
                if at + 1 < songs.len() {
                    app.actions.push(Action::QueueJump(place + 1));
                }
            }
            if widgets::pill_min_w(ui, "More like this", Some(icon::RADIO), true, BUTTON_W).on_hover_text("Let this song shape what comes next").clicked() {
                app.actions.push(Action::StationAdd(s.id.clone(), cur.clone()));
            }
        }
    });
}

fn menu(app: &mut App, ui: &mut Ui, s: &Station) {
    if widgets::menu_action_pencil(ui, "Rename") {
        app.station_rename = Some((s.id.clone(), s.name.clone()));
        app.actions.push(Action::Go(Page::Radio(s.id.clone())));
    }
    if widgets::menu_action(ui, Some(icon::TRASH_2), "Delete station") {
        app.actions.push(Action::DeleteStation(s.id.clone()));
    }
}

fn rename(app: &mut App, ui: &mut Ui, id: &str) {
    let Some((_, name)) = &mut app.station_rename else { return };
    let (mut save, mut cancel) = (false, false);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.allocate_ui(vec2((ui.available_width() - 190.0).clamp(120.0, 340.0), 42.0), |ui| {
            let field = super::text_field(ui, "", name, false, "Station name");
            let first = egui::Id::unique(("station-rename-focus", id));
            if !ui.data(|d| d.get_temp::<bool>(first).unwrap_or(false)) {
                field.request_focus();
                ui.data_mut(|d| d.insert_temp(first, true));
            }
            save |= field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            cancel |= ui.input(|i| i.key_pressed(egui::Key::Escape));
        });
        save |= pill(ui, "Save", None, true).clicked();
        cancel |= pill(ui, "Cancel", None, false).clicked();
    });
    if save {
        app.actions.push(Action::RenameStation(id.to_owned(), name.clone()));
    } else if cancel {
        app.station_rename = None;
    }
    if save || cancel {
        ui.data_mut(|d| d.remove_temp::<bool>(egui::Id::unique(("station-rename-focus", id))));
    }
}

fn plus(ui: &Ui, c: Pos2, r: f32, color: Color32) {
    let stroke = egui::Stroke::new(1.8, color);
    ui.painter().line_segment([pos2(c.x - r, c.y), pos2(c.x + r, c.y)], stroke);
    ui.painter().line_segment([pos2(c.x, c.y - r), pos2(c.x, c.y + r)], stroke);
}

/// The songs that shape the station, to add and take out.
fn shaped_by(app: &mut App, ui: &mut Ui, s: &Station, now: f64) {
    const H: f32 = 44.0;
    ui.label(RichText::new("Shaped by").font(theme::bold(18.0)).color(theme::text()));
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
        for t in &s.seeds {
            let removable = s.seeds.len() > 1;
            let g = widgets::galley(ui, &t.title, theme::semibold(13.5), theme::text(), 200.0);
            let (rect, resp) = ui.allocate_exact_size(vec2(g.size().x + if removable { 88.0 } else { 66.0 }, H), Sense::hover());
            let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.14);
            ui.painter().rect_filled(rect, H / 2.0, theme::glass(0.08 + 0.05 * h));
            paint_cover(ui, Rect::from_center_size(pos2(rect.left() + H / 2.0, rect.center().y), Vec2::splat(H - 10.0)), &t.thumbs, (H - 10.0) / 2.0, 1.0);
            ui.painter().galley(pos2(rect.left() + H + 4.0, rect.center().y - g.size().y / 2.0), g, theme::text());
            if removable {
                let x = Rect::from_center_size(pos2(rect.right() - 21.0, rect.center().y), Vec2::splat(28.0));
                let xr = named(ui.interact(x, resp.id.with("remove"), Sense::click()), "Remove").on_hover_text("Remove from this station").on_hover_cursor(egui::CursorIcon::PointingHand);
                icon_at(ui, x.center(), icon::X, 13.0, if xr.hovered() { theme::text() } else { theme::text_dim() });
                if xr.clicked() {
                    app.actions.push(Action::StationRemove(s.id.clone(), t.id.clone()));
                }
            }
        }
    });
    ui.add_space(14.0);
    search(app, ui, s, now);
}

/// Find a song to base the station on. Before anything is typed: the one playing.
fn search(app: &mut App, ui: &mut Ui, s: &Station, now: f64) {
    const WAIT: f64 = 0.3;
    let current = app.current().filter(|t| !s.is_seed(&t.id) && !from_spotify(t)).cloned();
    let Some(find) = &mut app.station_search else { return };
    ui.scope(|ui| {
        ui.set_max_width(ui.available_width().min(620.0));
        let field = super::text_field(ui, "", &mut find.text, false, "Add a song that has the sound you want");
        if std::mem::take(&mut find.focus) {
            field.request_focus();
            field.scroll_to_me(Some(egui::Align::Center));
        }
        if field.changed() {
            find.typed_at = now;
        }
        let query = find.text.trim().to_owned();
        if query.is_empty() {
            find.results.clear();
            find.asked.clear();
            find.waiting = false;
        } else if query != find.asked {
            let left = WAIT - (now - find.typed_at);
            if left <= 0.0 {
                find.asked = query.clone();
                find.waiting = true;
                app.backend.request(Req::StationSearch(query.clone()));
            } else {
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(left));
            }
        }
        ui.add_space(6.0);
        let shown: Vec<Track> = if query.is_empty() { current.into_iter().collect() } else { find.results.clone() };
        if shown.is_empty() && !query.is_empty() && query == find.asked && !find.waiting {
            ui.label(RichText::new("No songs found").font(theme::regular(13.5)).color(theme::text_dim()));
        }
        for t in shown {
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::click());
            let has = s.is_seed(&t.id);
            let resp = named(resp, &t.title);
            let resp = if has { resp } else { resp.on_hover_cursor(egui::CursorIcon::PointingHand) };
            let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() && !has, 0.12);
            ui.painter().rect_filled(rect, 8.0, theme::glass(0.07 * h));
            let art = Rect::from_min_size(pos2(rect.left() + 8.0, rect.center().y - 19.0), Vec2::splat(38.0));
            paint_cover(ui, art, &t.thumbs, theme::thumb_radius(), 1.0);
            let (x, w) = (art.right() + 12.0, (rect.width() - 110.0).max(20.0));
            text_at(ui, pos2(x, rect.center().y - 17.0), &t.title, theme::semibold(14.0), theme::text(), w);
            let by = if query.is_empty() { format!("Playing now \u{2022} {}", t.artist_line()) } else { t.artist_line() };
            text_at(ui, pos2(x, rect.center().y + 2.0), &by, theme::regular(12.5), theme::text_dim(), w);
            let c = pos2(rect.right() - 24.0, rect.center().y);
            if has {
                icon_at(ui, c, icon::CHECK, 16.0, theme::text_dim());
            } else {
                plus(ui, c, 6.5, theme::lerp_color(theme::text_dim(), theme::text(), h));
            }
            if resp.clicked() && !has {
                app.actions.push(Action::StationAdd(s.id.clone(), t));
            }
        }
    });
}

/// What it has played, folded away: a look back, not a list to play.
fn played(app: &mut App, ui: &mut Ui, s: &Station, now: f64) {
    let n = s.history.len();
    let rows = Rows::new(app, now);
    let (liked, acts) = (&app.liked, &mut app.actions);
    widgets::visible_rows(ui, n, |ui, i| {
        let t = &s.history[i];
        let o = rows.opts(liked, t, None, true);
        let full = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), widgets::ROW_H));
        let mut row_ui = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(full.min, full.max - vec2(80.0, 0.0))));
        if widgets::track_row(&mut row_ui, t, &o, acts).clicked() {
            acts.push(if o.current { Action::TogglePlay } else { Action::Play(vec![t.clone()], 0) });
        }
        ui.allocate_rect(full, Sense::hover());
        let h = theme::anim_bool(ui.ctx(), ui.scope_id().with("steer"), ui.rect_contains_pointer(full), 0.12);
        let button = |ui: &mut Ui, right: f32, name: &str, draw: &dyn Fn(&Ui, Pos2, Color32)| {
            let r = Rect::from_center_size(pos2(full.right() - right, full.center().y), Vec2::splat(30.0));
            let resp = named(ui.interact(r, ui.scope_id().with(name), Sense::click()), name).on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.hovered() {
                ui.painter().circle_filled(r.center(), 15.0, theme::glass(0.12));
            }
            draw(ui, r.center(), theme::with_alpha(if resp.hovered() { theme::text() } else { theme::text_dim() }, 0.45 + 0.55 * h));
            resp.clicked()
        };
        if button(ui, 54.0, "More like this", &|ui, c, col| plus(ui, c, 6.5, col)) {
            acts.push(Action::StationAdd(s.id.clone(), t.clone()));
        }
        if button(ui, 20.0, "Don't play this here", &|ui, c, col| icon_at(ui, c, icon::THUMBS_DOWN, 15.0, col)) {
            acts.push(Action::StationBlock(s.id.clone(), t.id.clone()));
        }
    });
}

// ------------------------------------------------------------------- sidebar

/// The sidebar's stations, above the playlists and round where those are square. `t`: how
/// far the sidebar is collapsed, `a`: its labels' opacity.
pub(super) fn sidebar(app: &mut App, ui: &mut Ui, t: f32, a: f32) {
    const ROW: f32 = 42.0;
    if app.stations.is_empty() {
        return;
    }
    let collapsed = app.sidebar_collapsed;
    let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0 * (1.0 - t)), Sense::hover());
    if a > 0.0 {
        ui.painter().text(pos2(head.left() + 8.0, head.center().y), Align2::LEFT_CENTER, "STATIONS", theme::semibold(11.0), theme::with_alpha(theme::text_faint(), a));
    }
    let accent = app.accent_color();
    let song_key = egui::Id::unique("song-drag-payload");
    let dragged: Option<Track> = ui.ctx().data(|d| d.get_temp::<Option<Track>>(song_key).flatten());
    let stations = app.stations.clone();
    // Never more than a third of what's left for the playlists; half a row shows there's more.
    let gap = ui.spacing().item_spacing.y;
    let max_h = (4.5 * (ROW + gap)).min(ui.available_height() * 0.36).max(ROW);
    let h = (stations.len() as f32 * (ROW + gap)).min(max_h);
    egui::ScrollArea::vertical().id_salt("sidebar-stations").max_height(h).min_scrolled_height(h).auto_shrink([false, true]).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
        for s in &stations {
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
            if !ui.is_rect_visible(rect) {
                continue;
            }
            let resp = named(resp, &s.name).on_hover_cursor(egui::CursorIcon::PointingHand);
            let resp = if collapsed { resp.on_hover_text(&s.name) } else { resp };
            let selected = matches!(&app.page, Page::Radio(id) if *id == s.id);
            let active = app.active_station.as_ref() == Some(&s.id) && app.current().is_some();
            let playing = active && (app.playing() || app.buffering);
            let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), ui.rect_contains_pointer(rect), 0.15);
            // The covers' column, as for the playlists below.
            let cx = rect.left() + 24.0 + ((RAIL_W - 28.0) * 0.5 - 24.0) * t;
            let bg = Rect::from_center_size(pos2(rect.center().x + (cx - rect.center().x) * t, rect.center().y), vec2(rect.width() + (ROW - rect.width()) * t, ROW));
            ui.painter().rect_filled(bg, 8.0, theme::glass(if selected || active { 0.08 } else { 0.0 } + 0.05 * h));
            if let Some(song) = &dragged
                && ui.rect_contains_pointer(rect)
            {
                ui.painter().rect_filled(bg, 8.0, theme::with_alpha(accent, 0.22));
                ui.painter().rect_stroke(bg, 8.0, egui::Stroke::new(1.5, accent), egui::StrokeKind::Inside);
                if !ui.input(|i| i.pointer.any_down()) {
                    app.actions.push(Action::StationAdd(s.id.clone(), song.clone()));
                    ui.ctx().data_mut(|d| d.insert_temp(song_key, None::<Track>));
                }
            }
            let art = Rect::from_center_size(pos2(cx, rect.center().y), Vec2::splat(32.0));
            emblem(ui, art.center(), 16.0, s, 0.0);
            let play = named(ui.interact(art, resp.id.with("play"), Sense::click()), "Play station").on_hover_cursor(egui::CursorIcon::PointingHand);
            let over = h * (1.0 - t);
            let shade = if active { 0.45 } else { 0.45 * over };
            if shade > 0.01 {
                ui.painter().circle_filled(art.center(), 16.0, Color32::from_black_alpha((shade * 255.0) as u8));
                if playing && over < 0.5 {
                    widgets::equalizer(ui, art.shrink(9.0), ui.input(|i| i.time), true, Color32::WHITE);
                } else {
                    widgets::play_pause_glyph(ui, art.center(), 7.0, theme::with_alpha(Color32::WHITE, if active { 1.0 } else { over }), playing);
                }
            }
            if a > 0.0 {
                let x = cx + 28.0;
                let font = if active || selected { theme::semibold(13.5) } else { theme::regular(13.5) };
                let color = if active { accent } else { theme::text() };
                text_at(ui, pos2(x, rect.center().y - 9.0), &s.name, font, theme::with_alpha(color, a), (rect.right() - x - 12.0).max(10.0));
            }
            egui::Popup::context_menu(&resp).show(|ui| {
                ui.set_width(190.0);
                menu(app, ui, s);
            });
            if play.clicked() && !collapsed {
                app.actions.push(if active { Action::TogglePlay } else { Action::PlayStation(s.id.clone()) });
            } else if resp.clicked() || play.clicked() {
                app.actions.push(Action::Go(Page::Radio(s.id.clone())));
            }
        }
    });
    ui.add_space(10.0);
}
