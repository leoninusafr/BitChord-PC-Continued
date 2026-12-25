//! Stations (see `crate::radio`): their page, their part of the sidebar, and keeping the
//! queue going with them.

use egui::{Align2, Color32, Pos2, Rect, RichText, Sense, Ui, Vec2, pos2, vec2};

use super::pages::{CircleGlyph, Rows, circle_action};
use super::shell::RAIL_W;
use super::widgets::{self, icon_at, named, paint_cover, pill, text_at};
use super::{Action, App, Page, drops};
use crate::backend::Req;
use crate::model::Track;
use crate::radio::Station;
use crate::theme::{self, icon};

/// The song search on a station's page.
pub(super) struct Search {
    station: String,
    /// Closed ones stay until they have folded away.
    open: bool,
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
        Self { station: station.to_owned(), open: true, text: String::new(), asked: String::new(), waiting: false, typed_at: 0.0, focus: true, results: Vec::new() }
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
    let label = deck(app, ui, &s);
    ui.add_space(4.0);
    // Needed now and then, so folded away; one at a time.
    let tuning = app.station_search.as_ref().is_some_and(|x| x.station == s.id && x.open);
    let open_id = egui::Id::unique(("station-played", &s.id));
    let looking_back = !tuning && !s.history.is_empty() && ui.data(|d| d.get_temp::<bool>(open_id).unwrap_or(false));
    let n = if s.history.is_empty() { 1.0 } else { 2.0 };
    // Under the two steering buttons, on the same grid.
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
    let left = row.center().x - (n * BUTTON_W + (n - 1.0) * BUTTON_GAP) / 2.0;
    let slot = |i: f32| Rect::from_min_size(pos2(left + i * (BUTTON_W + BUTTON_GAP), row.top()), vec2(BUTTON_W, 38.0));
    let shaped = format!("Shaped by {} song{}", s.seeds.len(), if s.seeds.len() == 1 { "" } else { "s" });
    // One soft highlight glides between them.
    let any = tuning || looking_back;
    let lit = theme::anim_bool(ui.ctx(), open_id.with("lit"), any, 0.25);
    let was = ui.data(|d| d.get_temp::<f32>(open_id.with("last"))).unwrap_or(0.0);
    let goal = if looking_back { 1.0 } else if tuning { 0.0 } else { was };
    ui.data_mut(|d| d.insert_temp(open_id.with("last"), goal));
    // Coming up, it starts where it belongs.
    let glide = theme::ease_in_out(theme::anim(ui.ctx(), open_id.with("glide"), goal, if lit < 0.05 { 0.001 } else { 0.35 }));
    ui.painter().rect_filled(slot(glide), 19.0, theme::glass(0.11 * lit));
    let flying = joining(ui, &s, label, app.shown_id());
    let covers: Vec<&Track> = s.seeds.iter().rev().filter(|t| flying.as_ref().is_none_or(|(f, ..)| f.id != t.id)).take(3).collect();
    let (tune, pile) = fold(ui, slot(0.0), "tune", &shaped, &covers, tuning);
    if tune.on_hover_text("See, add or remove the songs that set this station's sound").clicked() {
        match &mut app.station_search {
            Some(x) if tuning => x.open = false,
            x => *x = Some(Search::new(&s.id)),
        }
    }
    if n > 1.0 && fold(ui, slot(1.0), "played", "Played before", &[], looking_back).0.on_hover_text("What this station has played").clicked() {
        if let Some(x) = &mut app.station_search {
            x.open = false;
        }
        ui.data_mut(|d| d.insert_temp(open_id, !looking_back));
    }
    ui.add_space(18.0);
    let bar = app.bar_height();
    unfold(ui, open_id.with("tune-h"), tuning, bar, |ui| shaped_by(app, ui, &s, now));
    unfold(ui, open_id.with("played-h"), looking_back, bar, |ui| played(app, ui, &s, now));
    if let Some((t, from, r, k)) = flying {
        let e = theme::ease_in_out(k);
        let to = from + (pile - from) * e + vec2(0.0, -70.0 * (std::f32::consts::PI * e).sin());
        widgets::paint_disc(ui, open_id.with(("fly", &t.id)), to, r + (COVER - r) * e, &t.thumbs, 0.0, Color32::WHITE, 120);
    }
}

/// A song that has just been added flies to the others: it, where from (and how big), and
/// how far along.
fn joining(ui: &Ui, s: &Station, label: (Pos2, f32), current: Option<&str>) -> Option<(Track, Pos2, f32, f32)> {
    const SECS: f64 = 0.65;
    type Flight = (Vec<String>, Option<(String, Pos2, f32, f64)>);
    let id = egui::Id::unique(("station-seeds", &s.id));
    let now = ui.input(|i| i.time);
    let ids: Vec<String> = s.seeds.iter().map(|t| t.id.clone()).collect();
    let (known, mut flight): Flight = ui.data(|d| d.get_temp(id)).unwrap_or_else(|| (ids.clone(), None));
    if let Some(new) = ids.iter().find(|i| !known.contains(i)) {
        let (from, r) = if current == Some(new.as_str()) { label } else { (ui.input(|i| i.pointer.latest_pos()).unwrap_or(label.0), 19.0) };
        flight = Some((new.clone(), from, r, now));
    }
    flight = flight.filter(|f| now - f.3 < SECS);
    ui.data_mut(|d| d.insert_temp(id, (ids, flight.clone())));
    let (new, from, r, at) = flight?;
    ui.ctx().request_repaint();
    Some((s.seeds.iter().find(|t| t.id == new)?.clone(), from, r, ((now - at) / SECS) as f32))
}

/// The buttons under the record.
const BUTTON_W: f32 = 224.0;
const BUTTON_GAP: f32 = 10.0;
/// The little covers on one of them.
const COVER: f32 = 11.0;

/// A button that folds something out below it, with an arrow that says so. Also returns
/// where its first cover is.
fn fold(ui: &Ui, rect: Rect, key: &str, label: &str, covers: &[&Track], open: bool) -> (egui::Response, Pos2) {
    let resp = named(ui.interact(rect, ui.scope_id().with(("fold", key)), Sense::click()), label).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || open, 0.18);
    // Plain words until pointed at: the buttons above steer, these only show more.
    let over = theme::anim_bool(ui.ctx(), resp.id.with("over"), resp.hovered() && !open, 0.18);
    ui.painter().rect_filled(rect, rect.height() / 2.0, theme::glass(0.06 * over));
    let color = theme::lerp_color(theme::text_dim(), theme::text(), h);
    let g = widgets::galley(ui, label, theme::semibold(13.5), color, rect.width() - 44.0);
    // Makes room for a cover more, or less.
    let count = theme::anim(ui.ctx(), resp.id.with("n"), covers.len() as f32, 0.3);
    let pile = if count > 0.0 { 2.0 * COVER + (count - 1.0).max(0.0) * 12.0 + 9.0 } else { 0.0 };
    let x = rect.center().x - (pile + g.size().x + 20.0) / 2.0;
    let first = pos2(x + COVER, rect.center().y);
    for (i, t) in covers.iter().enumerate().rev() {
        let at = first + vec2(i as f32 * 12.0, 0.0);
        ui.painter().circle_filled(at, COVER + 1.5, theme::panel(1.0));
        widgets::paint_disc(ui, resp.id.with(("cover", &t.id)), at, COVER, &t.thumbs, 0.0, Color32::WHITE, 120);
    }
    let end = pos2(x + pile + g.size().x + 14.0, rect.center().y);
    ui.painter().galley(pos2(x + pile, rect.center().y - g.size().y / 2.0), g, color);
    let turn = theme::anim_bool(ui.ctx(), resp.id.with("open"), open, 0.3);
    let y = 2.4 * (1.0 - 2.0 * turn);
    ui.painter().add(egui::Shape::line(vec![end + vec2(-4.5, -y), end + vec2(0.0, y), end + vec2(4.5, -y)], egui::Stroke::new(1.7, color)));
    (resp, first)
}

/// What a button folds out: it grows into place and shrinks away again. While it grows, the
/// page scrolls along above the player bar (`bar` high).
fn unfold(ui: &mut Ui, id: egui::Id, open: bool, bar: f32, add: impl FnOnce(&mut Ui)) {
    let (mut h, mut growing): (f32, bool) = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    if !open && h <= 0.0 {
        return;
    }
    let view = ui.clip_rect();
    if !open {
        // A long list leaves from what's in view.
        h = h.min(view.height());
    }
    growing |= open && h <= 0.0;
    let (top, w) = (ui.cursor().min, ui.available_width());
    let rect = Rect::from_min_size(top, vec2(w, h));
    let mut inner = ui.new_child(egui::UiBuilder::new().id_salt(id).max_rect(Rect::from_min_size(top, vec2(w, 100_000.0))));
    inner.set_clip_rect(view.intersect(rect.expand2(vec2(16.0, 0.0))));
    let seen: f32 = ui.data(|d| d.get_temp(id.with("full"))).unwrap_or(1.0);
    inner.multiply_opacity(smooth(0.0, 0.8, h / seen.min(view.height()).max(1.0)));
    add(&mut inner);
    let full = inner.min_rect().height();
    ui.data_mut(|d| d.insert_temp(id.with("full"), full));
    let goal = if open { full } else { 0.0 };
    let dt = ui.input(|i| i.stable_dt).min(0.05);
    let mut next = goal + (h - goal) * (-dt * 11.0).exp();
    if (next - goal).abs() < 0.6 {
        next = goal;
        growing = false;
    }
    ui.data_mut(|d| d.insert_temp(id, (next, growing)));
    if next != h {
        ui.ctx().request_repaint();
    }
    ui.allocate_rect(rect, Sense::hover());
    if growing {
        let bottom = (top.y + next + bar + 24.0).min(top.y - 60.0 + view.height());
        ui.scroll_to_rect_animation(Rect::from_min_max(top, pos2(top.x + 1.0, bottom)), None, egui::style::ScrollAnimation::none());
    }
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
    let about = format!("In the style of {}. Always finding something new.", s.sounds_like());
    ui.label(widgets::galley_wrapped(ui, &about, theme::regular(14.5), theme::text_dim(), ui.available_width().min(620.0), 2));
}

/// Where the deck puts the songs: the one playing is 0, the next ones 1, 2, …, and the
/// ones before -1, -2, …. Defined in between too, so a song rolls from place to place.
struct Lane {
    center: Pos2,
    /// The radius of the cover in the middle.
    r: f32,
    half_w: f32,
}

/// Songs shown on each side.
const SIDE: f32 = 2.0;

impl Lane {
    /// Centre, radius and opacity of place `k`.
    fn at(&self, k: f32) -> (Pos2, f32, f32) {
        const SHRINK: f32 = 0.84;
        let (d, r1) = (k.abs(), self.r * 0.46);
        let x1 = self.r + 38.0 + r1;
        let (x, r) = if d < 1.0 {
            (x1 * d, self.r + (r1 - self.r) * d)
        } else {
            let q = SHRINK.powf(d - 1.0);
            (x1 + 2.25 * r1 * (1.0 - q) / (1.0 - SHRINK), r1 * q)
        };
        let edge = smooth(self.half_w + r * 0.5, self.half_w - r, x) * smooth(SIDE + 0.9, SIDE, d);
        // The one playing stands out, and what has played recedes a little more.
        let calm = 1.0 - if k < 0.0 { 0.5 } else { 0.2 } * d.min(1.0);
        (self.center + vec2(x * k.signum(), 0.0), r, edge * calm)
    }
}

/// The deck: the cover of the song playing in the middle, two songs before it on the left
/// and the next two on the right. They roll one place on when the song changes. Before it
/// plays, the station's own label is in the middle. Returns the middle one's centre and
/// radius.
fn deck(app: &mut App, ui: &mut Ui, s: &Station) -> (Pos2, f32) {
    let width = ui.available_width();
    let ctx = ui.ctx().clone();
    let id = egui::Id::unique(("station-deck", &s.id));
    let on_air = app.active_station.as_ref() == Some(&s.id) && app.current().is_some();
    let playing = on_air && (app.playing() || app.buffering);
    let loading = app.station_pending.as_ref().is_some_and(|(id, start, _)| *id == s.id && *start);
    let accent = app.accent_color();
    // How far the song has settled in the middle: everything that comes with it follows. It
    // waits a moment for its cover.
    let air_id = id.with("air");
    let here = on_air && {
        let now = ctx.input(|i| i.time);
        let since = ctx.data_mut(|d| *d.get_temp_mut_or_insert_with(air_id, || now));
        let late = now - since > 1.0;
        if !late {
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        }
        late || app.shown_index().and_then(|i| app.queue.tracks.get(i)).is_some_and(|t| widgets::disc_ready(ui, &t.thumbs, 544))
    };
    if !on_air {
        ctx.data_mut(|d| d.remove::<f64>(air_id));
    }
    // Once there it stays, whatever song comes next.
    let here = here || on_air && ctx.data(|d| d.get_temp::<bool>(air_id.with("here"))).unwrap_or(false);
    ctx.data_mut(|d| d.insert_temp(air_id.with("here"), here));
    // The first cover comes down onto the record (or lifts off it again), and once it lies
    // there the rest follows.
    let land = theme::anim(&ctx, air_id.with("land"), if here { 1.0 } else { 0.0 }, 1.45);
    let air = theme::ease_in_out(theme::anim(&ctx, air_id, if here && land > 0.75 { 1.0 } else { 0.0 }, 0.75));

    // The buttons under it stay in view on a small window too.
    let room = ui.clip_rect().height() - app.bar_height() - 52.0 - 104.0 - 170.0;
    let r = (width * 0.145).min(room / 2.0 - 14.0).clamp(68.0, 152.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 2.0 * r + 116.0 + 46.0 * air), Sense::hover());
    let lane = Lane { center: pos2(rect.center().x, rect.top() + 28.0 + r), r, half_w: width / 2.0 };
    let c = lane.center;
    app.record_at = c;

    // Motion runs up and down with the music, like a platter.
    // At rest while the window is in the background: a game has better use for the time.
    let run = if widgets::watched(&ctx) { theme::anim_bool(&ctx, id.with("run"), playing || loading, 0.6) } else { 0.0 };
    let step = widgets::since_last(&ctx, id.with("clock")) * run;
    let turn = (ctx.data(|d| d.get_temp::<f32>(id)).unwrap_or(0.0) + step) % 10_000.0;
    ctx.data_mut(|d| d.insert_temp(id, turn));
    if ui.is_rect_visible(rect) && run > 0.0 {
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }
    let p = ui.painter().clone();
    // The songs on the lane: the queue once the station plays, else what it played last time.
    // While Automix brings the next one in, that turns into the one in the middle, and the
    // others move up as far as the mix has got.
    let shown = if on_air { app.shown_index().unwrap_or(0) } else { 0 };
    let mix = app.mix_progress().filter(|_| on_air && app.queue.index.is_some_and(|i| i > 0 && i < app.queue.tracks.len()));
    let (queue, place): (&[Track], usize) = if on_air { (&app.queue.tracks, if mix.is_some() { app.queue.index.unwrap_or(1) - 1 } else { shown }) } else { (&s.seeds[..1], 0) };
    let mut songs: Vec<Track> = s.history.iter().filter(|h| !queue[..=app.queue.index.filter(|_| on_air).unwrap_or(place).min(queue.len() - 1)].iter().any(|q| q.id == h.id)).take(9).cloned().collect();
    songs.reverse();
    // Where the queue starts among them.
    let first = songs.len();
    songs.extend_from_slice(queue);
    let at = first + place;
    // The label stays a moment longer than its song, to leave the way it came.
    let label_id = id.with("label");
    let label: Option<Track> = if on_air { songs.get(at).cloned() } else { ctx.data(|d| d.get_temp(label_id)) };
    if on_air && let Some(t) = &label {
        ctx.data_mut(|d| d.insert_temp(label_id, t.clone()));
    }
    // Rolls to the next place when the song changes, from wherever a mix had got to; a
    // longer way cuts.
    let now = ctx.input(|i| i.time);
    let roll_id = id.with(("roll", on_air));
    let (goal, mixed) = (place as f32, mix.map(|x| smooth(0.0, 1.0, x)));
    let (mut from, mut to, mut since): (f32, f32, f64) = ctx.data(|d| d.get_temp(roll_id)).unwrap_or((goal, goal, now));
    let mut slid = from + (to - from) * smooth(0.0, 1.0, ((now - since) as f32) / (0.9 * theme::SPEED));
    if let Some(e) = mixed {
        slid = goal + e;
        (from, to, since) = (slid, slid, now);
    } else if to != goal {
        if (slid - goal).abs() > 1.01 {
            slid = goal;
        }
        (from, to, since) = (slid, goal, now);
    }
    if slid != goal {
        ctx.request_repaint();
    }
    ctx.data_mut(|d| d.insert_temp(roll_id, (from, to, since)));
    let off = goal - slid;

    // How far each song has turned. It keeps that as it rolls away, rather than spinning back.
    type Spins = std::collections::HashMap<String, f32>;
    let spins_id = id.with("spins");
    let mut spins: Spins = ctx.data(|d| d.get_temp(spins_id)).unwrap_or_default();
    if let Some(t) = &label {
        *spins.entry(t.id.clone()).or_default() += step * 0.3;
    }
    // Gone into the record, the next one has turned as far as that.
    if mix.is_some_and(|x| x > 0.65)
        && let Some((old, new)) = label.as_ref().zip(songs.get(at + 1))
    {
        let turned = spins.get(&old.id).copied().unwrap_or_default();
        spins.insert(new.id.clone(), turned);
    }
    if spins.len() > 40 {
        spins.retain(|k, _| songs.iter().skip(at.saturating_sub(4)).take(8).any(|t| t.id == *k));
    }
    ctx.data_mut(|d| d.insert_temp(spins_id, spins.clone()));

    let hub_r = r;
    let print = 1.0 - smooth(0.55, 0.75, land);
    shadow(&p, c, r, print);
    // The label turns from the press of play on, before there is a song to show.
    let print_turn = if loading || on_air { ctx.data(|d| d.get_temp::<f32>(id.with("print-turn"))).unwrap_or(0.0) + step * 0.3 } else { 0.0 };
    ctx.data_mut(|d| d.insert_temp(id.with("print-turn"), print_turn));
    label_print(ui, c, r, s, print, print_turn);
    // Far ones first, so the label lies on top.
    let mut places: Vec<i32> = (-3..=3).collect();
    places.sort_by_key(|k| std::cmp::Reverse(k.abs()));
    for k in places {
        let (mut pos, mut radius, mut alpha) = lane.at(k as f32 + off);
        let level = pos.y;
        // Those beside it float on a slow wave, barely there, while the music plays.
        let far = (k as f32 + off).abs().min(1.0);
        pos.y += (turn * 0.7 - (k as f32 + off) * 0.9).sin() * 0.012 * r * run * smooth(0.0, 1.0, far);
        if mix.is_some() && (k == 0 || k == 1) {
            // Those two are drops for now (see below).
            continue;
        }
        if k == 0 {
            // From close up, down onto the station's own picture, with a little give.
            let high = 1.0 - smooth(0.0, 0.82, land);
            radius *= 1.0 + 1.1 * high * high.sqrt() - 0.015 * (std::f32::consts::PI * smooth(0.72, 1.0, land)).sin();
            alpha *= smooth(0.0, 0.5, land);
        }
        if alpha < 0.02 {
            continue;
        }
        let i = at as i32 + k;
        let song = if k == 0 { label.as_ref() } else { usize::try_from(i).ok().and_then(|i| songs.get(i)) };
        let Some(t) = song else {
            // Not picked yet: the station decides when it gets there.
            if k > 0 {
                p.circle_filled(pos, radius, theme::glass(0.05 * alpha));
                p.circle_stroke(pos, radius, egui::Stroke::new(1.0, theme::glass(0.17 * alpha)));
            }
            continue;
        };
        let near = if mix.is_some() { 0.0 } else { (1.0 - (k as f32 + off).abs()).clamp(0.0, 1.0) };
        // Those waiting come in as the station starts.
        if k > 0 {
            alpha *= air;
        }
        // The shadow goes with the one in the middle.
        shadow(&p, pos, radius, near * alpha * (1.0 - print));
        // It rolls along the lane, so it turns with its place there too.
        let angle = spins.get(&t.id).copied().unwrap_or_default() + (k as f32 + off) * 0.7;
        widgets::paint_disc(ui, id.with(("song", &t.id)), pos, radius, &t.thumbs, angle, Color32::WHITE.gamma_multiply(alpha), if k.abs() <= 1 { 544 } else { 120 });
        // Over the hard edge of the picture.
        let rim = if theme::light() { egui::Stroke::new(2.5, theme::bg()) } else { egui::Stroke::new(1.5, Color32::from_black_alpha((120.0 * alpha) as u8)) };
        p.circle_stroke(pos, radius, rim);
        if k == 0 {
            continue;
        }
        let resp = named(ui.interact(Rect::from_center_size(pos, Vec2::splat(radius * 1.8)), id.with(("place", k)), Sense::click()), &t.title)
            .on_hover_text(format!("{}\n{}", t.title, t.artist_line()))
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(&ctx, resp.id.with("h"), resp.hovered(), 0.18);
        if h > 0.0 {
            p.circle_filled(pos, radius, Color32::from_black_alpha((110.0 * h) as u8));
            widgets::play_triangle(ui, pos, (radius * 0.3).min(11.0), Color32::from_white_alpha((255.0 * h) as u8));
        }
        if resp.clicked() {
            app.actions.push(if on_air && i as usize >= first { Action::QueueJump(i as usize - first) } else { Action::Play(vec![t.clone()], 0) });
        }
        if k > 0 && far_from_next(k as f32 + off) < 0.5 && width > 640.0 {
            let a = alpha * (1.0 - far_from_next(k as f32 + off) * 2.0);
            let w = radius * 2.0 + 44.0;
            let y = level + radius + 16.0;
            p.text(pos2(pos.x, y), Align2::CENTER_TOP, "Up next", theme::regular(12.0), theme::with_alpha(theme::text_dim(), a));
            let color = theme::with_alpha(theme::text(), a);
            let g = widgets::galley(ui, &t.title, theme::semibold(13.0), color, w);
            p.galley(pos2(pos.x - g.size().x / 2.0, y + 16.0), g, color);
        }
    }

    if let Some(x) = mix
        && let Some((old, new)) = songs.get(at).zip(songs.get(at + 1))
    {
        shadow(&p, c, r, 1.0);
        let angle = spins.get(&old.id).copied().unwrap_or_default();
        let secs = app.mix_from.as_ref().map_or(9.0, |h| h.mix).min(12.0);
        let (enter, leave) = drops::ways(x);
        // Turned, faded and floating like any song at its place on the lane.
        let drop = |t: &Track, k: f32, side: f32| drops::Drop {
            angle: spins.get(&t.id).copied().unwrap_or_default() + k * 0.7,
            alpha: lane.at(side).2,
            lift: (turn * 0.7 - k * 0.9).sin() * 0.012 * r * run * smooth(0.0, 1.0, k.abs()),
        };
        let mix = drops::Mix { from: &old.thumbs, to: &new.thumbs, x, secs: x * secs, slot: lane.at(1.0).0.x - c.x, angle, next: drop(new, 1.0 - enter, 1.0), last: drop(old, -leave, -1.0), style: app.station_bg };
        drops::paint(ui, c, r, 544, &mix, if theme::light() { egui::Stroke::new(2.5, theme::bg()) } else { egui::Stroke::new(1.5, Color32::from_black_alpha(120)) });
    }

    // The label plays and pauses.
    let name = if loading { "Loading" } else if playing { "Pause" } else { "Play" };
    let hub = named(ui.interact(Rect::from_center_size(c, Vec2::splat(hub_r * 2.0)), id.with("hub"), Sense::click()), name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let show = theme::anim_bool(&ctx, id.with("hub-show"), !playing || hub.hovered(), 0.25);
    if show > 0.01 {
        let b = (32.0 + 2.0 * theme::anim_bool(&ctx, id.with("hub-h"), hub.hovered(), 0.15)) * (0.8 + 0.2 * show);
        p.circle_filled(c, b, theme::with_alpha(Color32::WHITE, 0.95 * show));
        let ink = theme::with_alpha(Color32::from_gray(12), show);
        if loading {
            let pts = (0..=16).map(|i| c + Vec2::angled(turn * 7.0 + i as f32 * 0.26) * 12.0).collect();
            p.add(egui::Shape::line(pts, egui::Stroke::new(2.5, ink)));
        } else {
            widgets::play_pause_glyph(ui, c, 11.5, ink, playing);
        }
    }
    if hub.clicked() && !loading {
        app.actions.push(if on_air { Action::TogglePlay } else { Action::PlayStation(s.id.clone()) });
    }

    // Under it: what this is, and the two ways to steer. New words rise into place.
    let y = c.y + r + 26.0;
    let text_w = (width - 40.0).min(520.0);
    let cur = songs.get(first + shown).filter(|_| on_air).cloned();
    let (title, by) = match &cur {
        Some(t) => (t.title.clone(), t.artist_line()),
        None => ((if loading { "Picking songs…" } else { "Press play and see where it goes" }).to_owned(), "It picks new songs as it plays, for as long as you listen.".to_owned()),
    };
    let said_id = id.with("said");
    let since = match ctx.data(|d| d.get_temp::<(String, f64)>(said_id)) {
        Some((t, at)) if t == title => at,
        seen => {
            let at = if seen.is_some() { now } else { now - 9.0 };
            ctx.data_mut(|d| d.insert_temp(said_id, (title.clone(), at)));
            at
        }
    };
    let fresh = theme::ease_out((((now - since) / 0.35) as f32).clamp(0.0, 1.0));
    if fresh < 1.0 {
        ctx.request_repaint();
    }
    let line = |text: &str, y: f32, font: egui::FontId, color: Color32| {
        let color = theme::with_alpha(color, fresh);
        let g = widgets::galley(ui, text, font, color, text_w);
        ui.painter().galley(pos2(c.x - g.size().x / 2.0, y + 7.0 * (1.0 - fresh)), g, color);
    };
    line(&title, y, theme::bold(24.0), theme::text());
    line(&by, y + 33.0, theme::regular(14.0), theme::text_dim());
    let Some(cur) = cur else { return (c, hub_r) };
    let bar = Rect::from_center_size(pos2(c.x, y + 82.0), vec2(2.0 * BUTTON_W + BUTTON_GAP, 38.0));
    // Drawn over the room above, so the page stays put whichever of the two it shows.
    {
        let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::left_to_right(egui::Align::Center)));
        ui.multiply_opacity(smooth(0.45, 1.0, air));
        ui.spacing_mut().item_spacing.x = BUTTON_GAP;
        if s.is_seed(&cur.id) {
            let g = widgets::galley(ui, "This song shapes the station", theme::semibold(13.5), theme::text_dim(), bar.width());
            let x = bar.center().x - (g.size().x + 24.0) / 2.0;
            icon_at(ui, pos2(x + 8.0, bar.center().y), icon::CHECK, 16.0, accent);
            ui.painter().galley(pos2(x + 24.0, bar.center().y - g.size().y / 2.0), g, theme::text_dim());
        } else {
            if widgets::pill_min_w(ui, "Not for me", None, false, BUTTON_W).on_hover_text("Skip it and never play it here again").clicked() {
                app.actions.push(Action::StationBlock(s.id.clone(), cur.id.clone()));
                if first + shown + 1 < songs.len() {
                    app.actions.push(Action::QueueJump(shown + 1));
                }
            }
            if widgets::pill_min_w(ui, "More like this", None, true, BUTTON_W).on_hover_text("Let this song shape what comes next").clicked() {
                app.actions.push(Action::StationAdd(s.id.clone(), cur.clone()));
            }
        }
    }
    (c, hub_r)
}

/// How far a place is from that of the next song.
fn far_from_next(k: f32) -> f32 {
    (k - 1.0).abs()
}

/// A station's colour, for as long as its picture isn't painted yet.
fn paper(s: &Station) -> Color32 {
    const PAPER: [[u8; 3]; crate::radio::COLORS as usize] = [
        [196, 88, 62],
        [214, 165, 72],
        [52, 112, 122],
        [126, 154, 120],
        [226, 214, 190],
        [122, 78, 108],
        [112, 142, 186],
        [214, 154, 148],
        [142, 134, 72],
        [98, 106, 120],
    ];
    let [r, g, b] = PAPER[s.colors.unwrap_or_default() as usize % PAPER.len()];
    Color32::from_rgb(r, g, b)
}

/// Rings of `n` points round `c`, joined up; `at(ring, share of the way round)` gives each
/// point's distance and colour.
fn rings(c: Pos2, n: u32, count: u32, angle: f32, at: impl Fn(u32, f32) -> (f32, Color32)) -> egui::Shape {
    let mut mesh = egui::Mesh::default();
    for i in 0..=n {
        let share = i as f32 / n as f32;
        let dir = Vec2::angled(share * std::f32::consts::TAU + angle);
        for ring in 0..count {
            let (r, color) = at(ring, share);
            mesh.colored_vertex(c + dir * r, color);
            if i > 0 && ring > 0 {
                let b = i * count + ring;
                mesh.add_triangle(b, b - 1, b - count);
                mesh.add_triangle(b - 1, b - count, b - count - 1);
            }
        }
    }
    egui::Shape::mesh(mesh)
}

/// A station's own picture, small (see `crate::sleeve`).
pub(super) fn emblem(ui: &Ui, c: Pos2, r: f32, s: &Station) {
    let id = egui::Id::unique(("station-emblem", &s.id));
    if !widgets::paint_station_art(ui, id, c, r, &s.picture(), crate::sleeve::small(None), 0.0, Color32::WHITE) {
        ui.painter().circle_filled(c, r, paper(s));
    }
}

/// A soft shadow, as from a lamp above.
fn shadow(p: &egui::Painter, c: Pos2, r: f32, alpha: f32) {
    if alpha < 0.02 {
        return;
    }
    let dark = (if theme::light() { 16.0 } else { 62.0 } * alpha) as u8;
    p.add(rings(c + vec2(0.0, r * 0.07), 48, 3, 0.0, |ring, _| {
        [(r * 0.9, Color32::from_black_alpha(dark * 2)), (r * 1.03, Color32::from_black_alpha(dark)), (r * 1.24, Color32::TRANSPARENT)][ring as usize]
    }));
}

/// The station's picture on the record.
fn label_print(ui: &Ui, c: Pos2, r: f32, s: &Station, alpha: f32, angle: f32) {
    if alpha <= 0.0 {
        return;
    }
    let id = egui::Id::unique(("station-print", &s.id));
    ui.painter().circle_filled(c, r, theme::with_alpha(paper(s), alpha));
    widgets::paint_station_art(ui, id, c, r, &s.picture(), crate::sleeve::whole(), angle, Color32::WHITE.gamma_multiply(alpha));
}

fn menu(app: &mut App, ui: &mut Ui, s: &Station) {
    if widgets::menu_action_pencil(ui, "Rename") {
        app.station_rename = Some((s.id.clone(), s.name.clone()));
        app.actions.push(Action::Go(Page::Radio(s.id.clone())));
    }
    // How its picture is made. Picking the one it has goes back to what suits its songs.
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::hover());
    let gap = row.width() / crate::sleeve::Style::ALL.len() as f32;
    for (i, style) in crate::sleeve::Style::ALL.into_iter().enumerate() {
        let at = pos2(row.left() + gap * (i as f32 + 0.5), row.center().y);
        let on = s.look == Some(style);
        let id = egui::Id::unique(("station-look", &s.id, i));
        let resp = named(ui.interact(Rect::from_center_size(at, Vec2::splat(38.0)), id, Sense::click()), style.name())
            .on_hover_text(if on { format!("{}. Click for the one that suits its songs.", style.name()) } else { style.name().to_owned() })
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), id.with("h"), resp.hovered() || on, 0.12);
        ui.painter().circle_filled(at, 16.0 + 3.0 * h, if on { theme::text() } else { theme::glass(0.2) });
        if !widgets::paint_station_art(ui, id, at, 16.0, &s.picture(), crate::sleeve::small(Some(style)), 0.0, Color32::WHITE) {
            ui.painter().circle_filled(at, 16.0, paper(s));
        }
        if resp.clicked() {
            app.actions.push(Action::StationLook(s.id.clone(), (!on).then_some(style)));
        }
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
    search(app, ui, s, now);
    ui.add_space(16.0);
    // Columns, so twenty of them still read as a list. The latest first.
    const H: f32 = 56.0;
    const GAP: f32 = 12.0;
    let width = ui.available_width();
    let cols = ((width + GAP) / (260.0 + GAP)).floor().clamp(1.0, 4.0) as usize;
    let w = (width - GAP * (cols - 1) as f32) / cols as f32;
    let (area, _) = ui.allocate_exact_size(vec2(width, s.seeds.len().div_ceil(cols) as f32 * H), Sense::hover());
    for (i, t) in s.seeds.iter().rev().enumerate() {
        // Each glides to its new place when one comes or goes.
        let id = egui::Id::unique(("station-shaped", &s.id, &t.id));
        let x = theme::anim(ui.ctx(), id.with("x"), (i % cols) as f32, 0.3);
        let y = theme::anim(ui.ctx(), id.with("y"), (i / cols) as f32, 0.3);
        let rect = Rect::from_min_size(area.min + vec2(x * (w + GAP), y * H), vec2(w, H));
        if !ui.is_rect_visible(rect) {
            continue;
        }
        let resp = named(ui.interact(rect, id, Sense::click()), &t.title).on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), id.with("h"), ui.rect_contains_pointer(rect), 0.14);
        ui.painter().rect_filled(rect, 8.0, theme::glass(0.07 * h));
        let art = Rect::from_min_size(pos2(rect.left() + 8.0, rect.center().y - 20.0), Vec2::splat(40.0));
        paint_cover(ui, art, &t.thumbs, theme::thumb_radius(), 1.0);
        let (tx, tw) = (art.right() + 12.0, (w - 100.0).max(20.0));
        text_at(ui, pos2(tx, rect.center().y - 17.0), &t.title, theme::semibold(14.0), theme::text(), tw);
        text_at(ui, pos2(tx, rect.center().y + 2.0), &t.artist_line(), theme::regular(12.5), theme::text_dim(), tw);
        if s.seeds.len() > 1 {
            let c = pos2(rect.right() - 22.0, rect.center().y);
            let xr = named(ui.interact(Rect::from_center_size(c, Vec2::splat(30.0)), id.with("remove"), Sense::click()), "Remove").on_hover_text("Remove from this station").on_hover_cursor(egui::CursorIcon::PointingHand);
            let color = if xr.hovered() { theme::text() } else { theme::text_dim() };
            icon_at(ui, c, icon::X, 13.0, theme::with_alpha(color, 0.25 + 0.75 * h));
            if xr.clicked() {
                app.actions.push(Action::StationRemove(s.id.clone(), t.id.clone()));
            }
        }
        if resp.clicked() {
            app.actions.push(Action::Play(vec![t.clone()], 0));
        }
    }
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
    // What Automix is only just bringing in hasn't played yet.
    let coming = usize::from(app.mix_hold().is_some() && s.history.first().map(|t| t.id.as_str()) == app.current_id());
    let n = s.history.len() - coming;
    let rows = Rows::new(app, now);
    let (liked, acts) = (&app.liked, &mut app.actions);
    widgets::visible_rows(ui, n, |ui, i| {
        let t = &s.history[i + coming];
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

const SIDEBAR_ROW: f32 = 42.0;

/// How high the sidebar's stations may be with `room` left for them and the playlists:
/// never more than a third of it; half a row shows there's more.
pub(super) fn sidebar_rows(app: &App, ui: &Ui, room: f32) -> f32 {
    let row = SIDEBAR_ROW + ui.spacing().item_spacing.y;
    (app.stations.len() as f32 * row).min((4.5 * row).min(room * 0.36).max(SIDEBAR_ROW))
}

/// The sidebar's stations, beside the playlists and round where those are square. `t`: how
/// far the sidebar is collapsed, `a`: its labels' opacity, `h`: see [`sidebar_rows`].
pub(super) fn sidebar(app: &mut App, ui: &mut Ui, t: f32, a: f32, h: f32) {
    const ROW: f32 = SIDEBAR_ROW;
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
            emblem(ui, art.center(), 16.0, s);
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
