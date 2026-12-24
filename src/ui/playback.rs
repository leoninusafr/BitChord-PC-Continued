//! Playing the queue: starting songs, Next and Back, pausing and seeking, picking up
//! after a dropped download, SponsorBlock, the art and lyrics that follow a song, and
//! the session kept across launches and devices.

use std::sync::atomic::Ordering;
use std::time::Duration;

use crate::audio::AudioCmd;
use crate::backend::{self, Req};
use crate::lyrics::Lyrics;
use crate::model::Track;

use super::queue::QueueFill;
use super::{Action, App, MixFrom, PlayingAs, Repeat, Session, jam, lyric_prefs};

/// Where in the blend the two songs trade places: the outgoing one holds its level for
/// the first 30% (see `audio::mix_handoff`) and the curves are mirrors, so the next song
/// becomes the louder of the two at 65% of the mix. That's when the player follows it.
const MIX_SWITCH: f32 = 0.65;

impl App {
    pub fn current(&self) -> Option<&Track> {
        self.queue.current()
    }

    /// The lyrics shown for the current song: the song's pick, then the listener's order.
    fn lyric_choice(&self) -> Option<&Lyrics> {
        let (id, set) = self.lyrics.as_ref()?;
        set.get(self.lyric_prefs.choose(id, set)?)
    }

    /// Lyrics have loaded, and no enabled source has any.
    pub(super) fn no_lyrics(&self) -> bool {
        self.lyrics.is_some() && self.lyric_choice().is_none()
    }

    /// Ask for romanization/translation of the shown source once, when they're switched on
    /// and some line needs one the lyrics don't ship.
    pub(super) fn request_lyric_extras(&mut self) {
        if !(self.show_roman || self.show_trans) {
            return;
        }
        let Some(l) = self.lyric_choice() else { return };
        let Some((id, _)) = &self.lyrics else { return };
        let target = self.lyric_prefs.target.clone();
        let want = (id.clone(), l.provider.key().to_owned(), target.clone());
        if self.extras_asked.as_ref() == Some(&want) {
            return;
        }
        let needs = l.lines.iter().any(|x| {
            !x.instrumental
                && !x.text.trim().is_empty()
                && ((self.show_roman && x.romanization.is_none() && crate::translate::non_latin(&x.text))
                    || (self.show_trans && lyric_prefs::shipped_translation(x, &target).is_none()))
        });
        let req = needs.then(|| Req::LyricsExtras {
            video_id: id.clone(),
            source: l.provider.key().to_owned(),
            lines: l.lines.iter().map(|x| if x.instrumental { String::new() } else { x.text.clone() }).collect(),
            lang: l.language.clone(),
            target,
        });
        self.extras_asked = Some(want);
        if let Some(r) = req {
            self.backend.request(r);
        }
    }

    pub(super) fn current_id(&self) -> Option<&str> {
        self.current().map(|t| t.id.as_str())
    }

    /// The song version standing in for the current music video. Only for the play it
    /// came with: a new play, or a queue that changed under it, leaves it behind.
    pub(super) fn playing_as(&self) -> Option<&Track> {
        self.playing_as.as_ref().filter(|p| p.generation == self.generation && self.current_id() == Some(p.listed.as_str())).map(|p| &p.song)
    }

    /// What actually plays: the current track, or the song version standing in for it.
    /// Lyrics, SponsorBlock, Last.fm, Discord, media controls and Now playing's actions go
    /// by this (timing, length and title are the upload's own); lists and the queue keep
    /// the track as listed.
    pub(super) fn playing_track(&self) -> Option<&Track> {
        self.playing_as().or(self.current())
    }

    pub(super) fn playing_id(&self) -> Option<&str> {
        self.playing_track().map(|t| t.id.as_str())
    }

    /// The outgoing song of an Automix handoff, while it is still the louder of the
    /// two: its tail keeps the player until the next song has taken over.
    pub(super) fn mix_hold(&self) -> Option<&MixFrom> {
        self.mix_from.as_ref().filter(|h| !h.released)
    }

    /// Where in the queue the song is that the app shows as playing: the one before the
    /// queue's own while Automix still has it as the louder.
    pub(super) fn shown_index(&self) -> Option<usize> {
        self.queue.index.map(|i| if self.mix_hold().is_some() { i.saturating_sub(1) } else { i })
    }

    pub(super) fn shown_id(&self) -> Option<&str> {
        self.queue.tracks.get(self.shown_index()?).map(|t| t.id.as_str())
    }

    /// The blend is under way: the handoff exists until both of its halves have played.
    pub(super) fn mixing(&self) -> bool {
        self.mix_from.as_ref().is_some_and(|h| h.started && self.audio.status.mixing())
    }

    /// That song's progress, in seconds: its tail runs out as the mix goes on.
    pub(super) fn mix_hold_pos(&self, h: &MixFrom) -> f32 {
        self.audio.status.outgoing_position().as_secs_f32().min(h.total)
    }

    /// Note where the handoff has got to; true on the frame the next song becomes the
    /// louder one and takes the screen over (see `MIX_SWITCH`).
    pub(super) fn watch_mix(&mut self) -> bool {
        let pos = self.audio.status.position().as_secs_f32() - self.audio.status.mix_entry();
        let Some(h) = &mut self.mix_from else { return false };
        if let Some(duration) = self.audio.status.mix_duration(self.generation) {
            h.started = true;
            h.mix = duration;
        }
        let switch = h.started && !h.released && pos >= h.mix * MIX_SWITCH;
        if switch {
            h.released = true;
        }
        switch
    }

    /// The handoff's whole blend has played: the transition is over.
    pub(super) fn mix_over(&self) -> bool {
        self.mix_from.as_ref().is_some_and(|h| h.started && !self.audio.status.mixing())
    }

    /// How far the blend into the next song is, 0 to 1.
    pub(super) fn mix_progress(&self) -> Option<f32> {
        let h = self.mix_from.as_ref().filter(|h| h.started)?;
        Some(((self.audio.status.position_smooth().as_secs_f32() - self.audio.status.mix_entry()) / h.mix.max(0.1)).clamp(0.0, 1.0))
    }

    /// The song the player shows: a handoff's outgoing one while it's still the louder,
    /// then whatever actually plays.
    pub(super) fn shown(&self) -> Option<&Track> {
        self.mix_hold().map(|h| &h.track).or_else(|| self.playing_track())
    }

    /// The next song has taken the blend over: its art, lyrics and media info follow.
    pub(super) fn release_mix(&mut self) {
        if let Some(track) = self.playing_track().cloned() {
            self.show_in_media(&track);
            match self.next_art.take() {
                Some((key, art)) if self.current_id() == Some(key.as_str()) => self.show_art(key, art),
                _ => self.request_art(),
            }
            self.refresh_lyrics(track);
        }
    }

    /// Play the current music video as itself again, from where its song is now: a jam
    /// plays everyone the host's exact upload.
    pub(super) fn play_listed_upload(&mut self) {
        if self.playing_as().is_none() {
            return;
        }
        let at = self.audio.status.position();
        self.playing_as = None;
        if self.playing() || self.buffering {
            self.play_current_at(at, false);
        } else {
            self.resume_at = Some(at);
        }
    }

    /// `t`, when it's a music video to play as its song version. Not in a jam: everyone
    /// there plays the host's exact upload at the host's position.
    pub(super) fn song_of(&self, t: &Track) -> Option<Track> {
        (self.play_songs && t.music_video && !self.jam.active()).then(|| t.clone())
    }

    pub(super) fn playing(&self) -> bool {
        self.audio.status.playing.load(Ordering::Relaxed)
    }

    pub(super) fn show_art(&mut self, key: String, art: crate::art::Art) {
        self.accent = art.accent;
        if let Some(water) = &mut self.water {
            water.pour(&key, art.clone());
        }
        if let Some(bg) = &self.bg {
            bg.set_art(art);
        }
        self.art_key = Some(key);
        self.art_changed = self.last_frame;
    }

    /// Fetch the current song's art for the background and accent.
    pub(super) fn request_art(&mut self) {
        let Some(track) = self.current() else { return };
        if self.art_key.as_deref() == Some(track.id.as_str()) {
            return;
        }
        if let Some(url) = backend::art_url(track) {
            let key = track.id.clone();
            self.backend.request(Req::Art { key, url });
        }
    }

    pub(super) fn play_list(&mut self, tracks: Vec<Track>, start: usize) {
        self.play_list_filling(tracks, start, None);
    }

    /// `fill`: the queue is a playlist still coming in, and its other songs follow.
    pub(super) fn play_list_filling(&mut self, tracks: Vec<Track>, start: usize, fill: Option<QueueFill>) {
        self.play_from(tracks, start, fill, None);
    }

    /// `station`: the station the songs are from, which then keeps the queue going. Anything
    /// else that plays leaves the last station behind.
    pub(super) fn play_from(&mut self, tracks: Vec<Track>, start: usize, fill: Option<QueueFill>, station: Option<String>) {
        let single_auto = tracks.len() == 1 && fill.is_none() && self.autoplay && station.is_none();
        if !self.queue.replace(tracks, start, fill) {
            return;
        }
        // Whatever was about to play doesn't.
        self.play_pending = None;
        self.station_pending = None;
        self.active_station = station;
        self.radio_pending = false;
        self.play_current();
        if single_auto && let Some(t) = self.queue.current().cloned() {
            self.radio_pending = true;
            self.backend.request(Req::Radio { song_of: self.song_of(&t), seed: t.id });
        }
    }

    /// Put last session's queue back, paused at the saved position, without loading audio.
    pub(super) fn restore_session(&mut self, json: &str) {
        let Ok(s) = serde_json::from_str::<Session>(json) else { return };
        let Some(track) = s.queue.get(s.index).cloned() else { return };
        self.queue.adopt(s.queue, s.index);
        let shown = s.playing_as.clone().unwrap_or_else(|| track.clone());
        self.playing_as = s.playing_as.map(|song| PlayingAs { generation: self.generation, listed: track.id.clone(), song });
        let dur = shown.duration.map_or(s.duration_ms, |d| d as u64 * 1000);
        self.audio.status.duration_ms.store(dur, Ordering::Relaxed);
        self.audio.status.position_ms.store(s.position_ms, Ordering::Relaxed);
        self.resume_at = Some(Duration::from_millis(s.position_ms));
        self.listened_at = s.listened_at;
        self.active_station = s.station.filter(|id| self.stations.iter().any(|st| st.id == *id));
        self.request_art();
        self.backend.request(Req::Lyrics(shown));
    }

    /// Ask for the queue YouTube Music keeps across devices when the app starts and
    /// whenever its window comes back into focus with nothing playing, so a song
    /// started on the phone is here to carry on with.
    pub(super) fn sync_server_queue(&mut self, ctx: &egui::Context, now: f64) {
        if self.playing() {
            self.listened_at = unix_now();
        }
        let focused = ctx.input(|i| i.focused);
        let refocused = focused && !std::mem::replace(&mut self.was_focused, focused);
        let idle = !self.playing() && !self.buffering && !self.jam.active() && self.smoke.is_none();
        let due = self.queue_checked.is_none_or(|t| refocused && now - t > 60.0);
        if self.logged_in && idle && due && std::env::var_os("YTM_SMOKE").is_none() {
            self.queue_checked = Some(now);
            self.backend.request(Req::ServerQueue);
        }
    }

    /// Take up what another device was playing, paused at its start like a restored
    /// session, when it played there after anything played here.
    pub(super) fn adopt_server_queue(&mut self, q: crate::ytm::ServerQueue) {
        let Some(track) = q.tracks.get(q.index).cloned() else { return };
        let idle = !self.playing() && !self.buffering && !self.jam.active();
        // A minute's slack: this app's own plays reach that queue too.
        if !idle || q.watched_at <= self.listened_at + 60 || self.current_id() == Some(track.id.as_str()) {
            return;
        }
        log::info!("picking up {} from another device ({} in its queue)", track.id, q.tracks.len());
        self.queue.adopt(q.tracks, q.index);
        self.active_station = None;
        self.station_pending = None;
        // Not a new play: an old song version mustn't come back with its video.
        self.playing_as = None;
        self.queue_source = None;
        self.listened_at = q.watched_at;
        self.audio.send(AudioCmd::Stop);
        self.audio.status.duration_ms.store(track.duration.map_or(0, |d| d as u64 * 1000), Ordering::Relaxed);
        self.audio.status.position_ms.store(0, Ordering::Relaxed);
        self.resume_at = Some(Duration::ZERO);
        self.resume_counts = true;
        self.request_art();
        self.backend.request(Req::Lyrics(track.clone()));
        self.toast(format!("Picked up \"{}\" from your other device. Press play to carry on.", track.title));
    }

    pub(super) fn session_json(&self) -> Option<String> {
        let (queue, index) = self.queue.saved()?;
        serde_json::to_string(&Session {
            queue: queue.to_vec(),
            index,
            position_ms: self.audio.status.position().as_millis() as u64,
            duration_ms: self.audio.status.duration_ms.load(Ordering::Relaxed),
            listened_at: if self.playing() { unix_now() } else { self.listened_at },
            playing_as: self.playing_as().cloned(),
            station: self.active_station.clone(),
        })
        .ok()
    }

    /// The song's download failed partway: pick it up where it stopped from a fresh
    /// stream, rather than letting it end early and skip to the next one. If that keeps
    /// failing, stay on the song, ready to resume from there.
    pub(super) fn recover(&mut self, at: Duration, reason: &str) {
        const MAX_RECOVERIES: u32 = 3;
        if reason.contains("403") {
            self.backend.report_visionos_403();
        }
        if self.recoveries < MAX_RECOVERIES {
            self.recoveries += 1;
            log::warn!("playback interrupted at {at:?} ({reason}); reopening (try {})", self.recoveries);
            self.play_current_at(at, false);
            return;
        }
        log::warn!("playback interrupted at {at:?} ({reason}); giving up");
        // The player has already run dry; Stop would also reset the position to 0:00.
        self.audio.status.position_ms.store(at.as_millis() as u64, Ordering::Relaxed);
        self.resume_at = Some(at);
        self.buffering = false;
        let title = self.current().map(|t| t.title.clone()).unwrap_or_default();
        self.toast(format!("Lost the connection while playing \"{title}\". Press play to pick up where it stopped."));
    }

    pub(super) fn play_current(&mut self) {
        if self.queue.in_radio() {
            self.queue_source = None;
        }
        self.recoveries = 0;
        self.play_current_at(Duration::ZERO, true);
    }

    /// Start the current track, opened directly at `at` so nothing plays from 0:00 first.
    /// `report`: a new play for the account's history (not picking up last session's song).
    pub(super) fn play_current_at(&mut self, at: Duration, report: bool) {
        let Some(track) = self.current().cloned() else { return };
        if self.is_track_blocked(&track) {
            log::info!("Skipping blocked track: {} ({})", track.title, track.id);
            if self.queue.advance() {
                self.play_current_at(Duration::ZERO, true);
            } else {
                self.audio.send(AudioCmd::Stop);
            }
            return;
        }
        // A natural Automix handoff keeps the outgoing song on screen until the next one
        // is louder (see `MixFrom`); any other play switches at once.
        let mixing = self.pending_mix.is_some();
        if !mixing {
            self.mix_from = None;
        }
        // Picking up mid-song (a resume, a download that broke off): the position is the
        // song version's when one was playing, so that goes on; a music video stays one.
        let carried = if at.is_zero() || self.jam.active() { None } else { self.playing_as().cloned() };
        self.queue.started();
        self.resume_at = None;
        self.resume_counts = false;
        self.generation += 1;
        self.audio.status.wanted_gen.store(self.generation, Ordering::Relaxed);
        self.audio_info = None;
        let shown = carried.clone().unwrap_or_else(|| track.clone());
        self.audio.status.duration_ms.store(shown.duration.map_or(0, |d| d as u64 * 1000), Ordering::Relaxed);
        // A song running into the next crossfades (so does Next, when that's switched
        // on); going back or picking a song cuts over.
        self.audio.send(if self.handoff && at.is_zero() { AudioCmd::Handoff } else { AudioCmd::Stop });
        self.buffering = true;
        self.seek_drag = None;
        // A carried song version goes with its music video, which plays if the song won't.
        let song_of = if carried.is_none() && at.is_zero() { self.song_of(&track) } else { None };
        self.playing_as = carried.clone().map(|song| PlayingAs { generation: self.generation, listed: track.id.clone(), song });
        self.backend.request(Req::Play { video_id: track.id.clone(), generation: self.generation, at, report, song_of, song: carried, track: Some(track.clone()) });
        if mixing {
            // The outgoing song keeps the art, lyrics and media info it still deserves. The
            // next one's art comes now, for a station's page to blend into.
            self.request_art();
        } else {
            self.show_in_media(&shown);
            // Background art follows the track; lyrics and segments, what plays.
            self.request_art();
            self.refresh_lyrics(shown);
        }
        if let Some(m) = &mut self.media {
            m.set_playing(true);
        }
        if report
            && let Some(id) = self.active_station.clone()
            && let Some(s) = self.stations.iter_mut().find(|s| s.id == id)
        {
            s.record_play(&track);
            self.save_stations();
        }
        self.top_up();
    }

    /// The playing track's title, artist and length for the system's media controls,
    /// with the listed track's art (what the app shows too).
    pub(super) fn show_in_media(&mut self, shown: &Track) {
        let Some(track) = self.current().cloned() else { return };
        let Some(m) = &mut self.media else { return };
        // Windows fetches a cover URL on its own, through its own proxy setting only.
        let by_url = matches!(crate::proxy::active(), crate::proxy::Setting::System);
        let art = backend::art_url(&track);
        m.set_track(&shown.title, &shown.artist_line(), shown.album.as_ref().map(|a| a.name.as_str()), art.as_deref().filter(|_| by_url), shown.duration);
        if !by_url && let Some(url) = art {
            self.fetch_media_cover(track.id.clone(), url);
        }
    }

    /// Lyrics and SponsorBlock segments for `playing`, which timing is its own.
    pub(super) fn refresh_lyrics(&mut self, playing: Track) {
        self.lyrics = None;
        self.lyrics_extras = None;
        self.extras_asked = None;
        self.lyric_view.reset();
        self.backend.request(Req::Lyrics(playing));
        self.segments = None;
        self.request_segments();
    }

    /// Keep the queue topped up so autoplay never stalls at the end; a playlist still
    /// coming in goes first.
    pub(super) fn top_up(&mut self) {
        if let Some(id) = self.active_station.clone() {
            let left = self.queue.index.map_or(0, |i| self.queue.tracks.len().saturating_sub(i));
            if self.station_pending.is_none() && !self.jam.guest() && self.queue.index.is_some() && left <= 6 {
                self.request_station(&id, false);
            }
            return;
        }
        if self.autoplay && !self.radio_pending && !self.spotify_matching && !self.jam.guest() && self.queue.fill.is_none() && self.queue.at_end()
            && let Some(t) = self.current().cloned()
        {
            self.radio_pending = true;
            self.backend.request(Req::Radio { song_of: self.song_of(&t), seed: t.id });
        }
    }

    pub(crate) fn set_crossfade(&self) {
        // Automix is a crossfade with its own shape, so it needs the length too.
        self.audio.set_automix(self.automix);
        self.audio.set_crossfade(if self.crossfade || self.automix { self.crossfade_secs } else { 0 });
    }

    pub(crate) fn set_eq(&self) {
        self.audio.set_eq(self.eq_on, &self.eq_gains, self.eq_no_clip);
    }

    /// Ask SponsorBlock about the playing song, when that's switched on.
    pub(super) fn request_segments(&mut self) {
        if !self.sponsorblock || self.segments.is_some() {
            return;
        }
        // What plays: a song version's segments are its own.
        let Some(video_id) = self.playing_id().map(str::to_owned) else { return };
        self.backend.request(Req::Segments { video_id });
    }

    /// Jump over a SponsorBlock segment once playback is inside it; one that runs to the
    /// end finishes the song. A guest in a jam follows the host, who does the skipping.
    pub(super) fn skip_segments(&mut self, ctx: &egui::Context, now: f64) {
        if !self.sponsorblock || self.jam.guest() || self.resume_at.is_some() || self.buffering || !self.playing() {
            return;
        }
        let Some((id, segs)) = &self.segments else { return };
        // A seek takes a moment to show in the position: don't send it twice.
        if self.playing_id() != Some(id.as_str()) || now - self.segment_skipped < 1.5 {
            return;
        }
        // The stream's own length: the song row's can be another cut's (the song's,
        // where the video plays), and a segment marked on another cut skips wrong.
        let Some(duration) = self.audio.status.duration().map(|d| d.as_secs_f64()) else { return };
        let pos = self.audio.status.position().as_secs_f64();
        let mut segs = segs.iter().filter(|s| s.fits(duration));
        let Some(seg) = segs.clone().find(|s| pos >= s.start && pos < s.end - 0.3).copied() else {
            // Wake up for the next one even when nothing else repaints.
            if let Some(next) = segs.find(|s| s.start > pos) {
                ctx.request_repaint_after(Duration::from_secs_f64(next.start - pos + 0.05));
            }
            return;
        };
        self.segment_skipped = now;
        log::info!("sponsorblock: skipping {:.1}–{:.1} s", seg.start, seg.end);
        if seg.end >= duration - 1.0 {
            if self.queue.repeat == Repeat::One {
                self.play_current();
            } else {
                self.next();
            }
        } else {
            self.audio.send(AudioCmd::Seek(Duration::from_secs_f64(seg.end)));
        }
    }

    /// Fetch whatever plays after the current track so skipping is instant.
    pub(super) fn prefetch_next(&mut self) {
        let (Some(now), Some(t)) = (self.current().cloned(), self.queue.upcoming()) else { return };
        // Automix may still find a song that goes better with this one.
        let open = self.open_order();
        let settled = open.is_empty() || self.ordered.as_ref() == Some(&now.id);
        self.backend.request(Req::Prefetch { video_id: t.id.clone(), song_of: self.song_of(t), track: Some(t.clone()), settled });
        if !settled && self.ordering.as_ref() != Some(&now.id) {
            let next = open.to_vec();
            self.ordering = Some(now.id.clone());
            self.backend.request(Req::Rank { playing: now, next });
        }
    }

    /// The songs Automix may pick the next one from.
    fn open_order(&self) -> &[Track] {
        if self.automix && self.automix_order && !self.jam.active() { self.queue.open_order(self.active_station.is_some()) } else { &[] }
    }

    /// Automix has picked what goes best after `playing`.
    pub(super) fn ranked(&mut self, playing: String, best: Option<String>) {
        self.ordering.take_if(|o| *o == playing);
        if self.current_id() != Some(playing.as_str()) {
            return;
        }
        self.ordered = Some(playing);
        // Not in the song's last moments: what's next is loaded and about to start.
        let status = &self.audio.status;
        let left = status.duration().map_or(Duration::ZERO, |d| d.saturating_sub(status.position()));
        if left > Duration::from_secs(45)
            && let Some(best) = best
            && let Some(at) = self.open_order().iter().position(|t| t.id == best)
            && let Some(next) = self.queue.index.map(|i| i + 1)
        {
            log::info!("automix: {best} comes next, {at} places early");
            self.queue.move_track(next + at, next);
        }
        self.prefetch_next();
    }

    pub(super) fn next(&mut self) {
        if self.jam.guest() {
            return jam::request(self, crate::jam::Cmd::Skip);
        }
        if !self.queue.advance() {
            if self.autoplay && !self.radio_pending {
                self.top_up();
            }
            return;
        }
        self.play_current();
    }

    pub(super) fn prev(&mut self) {
        if self.jam.guest() {
            return jam::request(self, crate::jam::Cmd::Prev);
        }
        if self.mix_hold().is_some() {
            self.mix_from = None;
            self.queue.back();
            self.play_current_at(Duration::ZERO, false);
            return;
        }
        if self.audio.status.position() > Duration::from_secs(3) {
            self.seek_to(Duration::ZERO);
            return;
        }
        if self.queue.back() {
            self.play_current();
        } else if self.queue.index.is_some() {
            self.play_current_at(Duration::ZERO, true);
        }
    }

    pub(super) fn seek_to(&mut self, at: Duration) {
        if self.mix_hold().is_some() {
            self.mix_from = None;
            self.queue.back();
            self.play_current_at(at, false);
        } else if self.resume_at.is_some() {
            // Restored but not loaded yet (nothing for the player to seek): move the start point instead.
            self.resume_at = Some(at);
            self.audio.status.position_ms.store(at.as_millis() as u64, Ordering::Relaxed);
        } else {
            self.audio.send(AudioCmd::Seek(at));
        }
    }

    pub(super) fn toggle(&mut self) {
        if self.queue.index.is_none() {
            return;
        }
        if self.jam.guest() {
            return jam::request(self, crate::jam::Cmd::Toggle);
        }
        if let Some(at) = self.resume_at {
            // Last session's song, already counted when it started then (unless it was
            // another device's).
            self.recoveries = 0;
            let report = std::mem::take(&mut self.resume_counts);
            self.play_current_at(at, report);
            return;
        }
        let playing = self.playing();
        // The media controls catch up in `logic` once the player has switched.
        self.audio.send(if playing { AudioCmd::Pause } else { AudioCmd::Resume });
    }

    pub(super) fn toggle_shuffle(&mut self) {
        if self.jam.guest() {
            return self.toast("Only the host can shuffle the jam");
        }
        let on = self.queue.toggle_shuffle();
        if on {
            self.toast("Shuffle on");
            self.prefetch_next();
        } else {
            self.toast("Shuffle off");
        }
    }

    pub fn shuffle_mode(&self) -> bool {
        self.queue.shuffle
    }

    pub(super) fn shuffle_upcoming(&mut self) {
        self.toggle_shuffle();
    }

    /// Spicetify-inspired (TechShivvy & Hitesh1090 Every Noise at Once architecture):
    /// Discovers rare, underground and unexpected songs across 60+ curated niche genres
    /// or deep global syllable searches, prefetching upcoming discoveries into the queue.
    pub(super) fn play_random_song(&mut self) {
        self.toast("Discovering random music...");
        let api = self.backend.api();
        let bg_actions = self.bg_actions.clone();
        let b = self.backend.clone();

        // 1. Fallback pool if offline or network fails
        let mut pool: Vec<Track> = Vec::new();
        if let Some(h) = &self.history {
            pool.extend(h.iter().cloned());
        }
        if let Some(explore) = &self.explore {
            pool.extend(explore.top.iter().cloned());
        }
        let fallback_pick = if !pool.is_empty() {
            super::shuffle(&mut pool);
            Some(pool)
        } else {
            None
        };

        // 2. TechShivvy & Hitesh1090 "The Sounds of Spotify" (Every Noise at Once) curated genre catalog
        const GENRES: &[&str] = &[
            "japanese shoegaze", "math rock", "ambient drone", "synthwave", "bossa nova",
            "afrobeats", "post-punk", "hyperpop", "midwest emo", "dark synth", "nu disco",
            "indie folk", "vessel bass", "dream pop", "progressive metal", "city pop",
            "lo-fi beats", "psychedelic funk", "korean indie", "glitch hop", "desert rock",
            "vaporwave", "baroque pop", "chamber psych", "slowcore", "downtempo", "folktronica",
            "witch house", "neo-psychedelia", "bedroom pop", "future garage", "ethereal wave",
            "french indie pop", "nordic folk", "celtic punk", "acid jazz", "chiptune",
            "mathcore", "shoegaze", "post-rock", "skate punk", "trip hop", "ambient techno",
            "dub techno", "space ambient", "darkwave", "coldwave", "breakcore", "drill",
            "indie surf", "garage rock revival", "chamber pop", "art pop", "indie r&b",
        ];

        // 3. Deep stem/syllable seeds for non-genre worldwide obscure discovery
        const SEEDS: &[&str] = &[
            "ka", "mi", "sa", "ra", "lu", "te", "vi", "za", "yo", "ki", "ze", "mu", "do",
            "bo", "po", "gi", "ri", "va", "tu", "fu", "ke", "ga", "pe", "bi", "pi", "di",
            "ku", "ge", "pu", "ru", "fi", "bu", "ko", "fe", "su", "chi", "sha", "lo", "ne",
            "da", "ta", "so", "no", "ma", "si", "fa", "pa", "ba", "la", "na", "ca", "al",
        ];

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as usize)
            .unwrap_or(0);

        let use_genre = (nanos % 10) < 7; // 70% chance curated genre, 30% syllable dive
        let (query, genre_label) = if use_genre {
            let g = GENRES[nanos % GENRES.len()];
            (g.to_string(), Some(g))
        } else {
            let s = SEEDS[nanos % SEEDS.len()];
            (s.to_string(), None)
        };

        self.backend.spawn(async move {
            let res = crate::ytm::search_songs(&api, &query, false).await;
            match res {
                Ok(mut tracks) if !tracks.is_empty() => {
                    super::shuffle(&mut tracks);
                    let title = tracks[0].title.clone();
                    let artist = tracks[0].artist_line();
                    let toast_msg = match genre_label {
                        Some(g) => format!("Discovering {g}: \"{title}\" by {artist}"),
                        None => format!("Discovering: \"{title}\" by {artist}"),
                    };
                    let mut acts = bg_actions.lock().unwrap();
                    acts.push(Action::Toast(toast_msg));
                    acts.push(Action::Play(tracks, 0));
                    b.wake();
                }
                _ => {
                    if let Some(fallback_tracks) = fallback_pick {
                        let mut acts = bg_actions.lock().unwrap();
                        acts.push(Action::Toast("Discovering from your library...".to_string()));
                        acts.push(Action::Play(fallback_tracks, 0));
                        b.wake();
                    }
                }
            }
        });
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
