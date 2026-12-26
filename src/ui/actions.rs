//! What clicks and keys ask for: the actions pages queue up, and keyboard shortcuts.

use std::time::Duration;

use crate::backend::Req;
use crate::model::{Target, Track};

use super::lists::LIKED_MUSIC;
use super::queue::QueueFill;
use super::station::from_spotify;
use super::{Action, App, Dialog, LibTab, NpTab, Page, RightTab, jam, transfer};

impl App {
    pub(super) fn apply(&mut self, a: Action) {
        // In someone else's jam, playback changes become requests to the host.
        let a = if self.jam.guest() {
            match jam::guest_action(self, a) {
                Some(a) => a,
                None => return,
            }
        } else {
            a
        };
        // The first result opened after a search is what Recently Searched remembers.
        self.remember_search_click(&a);
        match a {
            // Clicking the song that's already playing pauses/resumes it, not restart it.
            Action::Play(tracks, i) if tracks.get(i).is_some_and(|t| self.current_id() == Some(t.id.as_str())) && self.resume_at.is_none() => {
                self.toggle()
            }
            Action::Play(tracks, i) => {
                if let Some(t) = tracks.get(i) {
                    if t.id.starts_with("sp:") || t.id.starts_with("spotify:") {
                        let sp_tracks: Vec<crate::transfer::spotify::Track> = tracks.iter().map(|tr| {
                            crate::transfer::spotify::Track {
                                name: tr.title.clone(),
                                artists: tr.artists.iter().map(|a| a.name.clone()).collect(),
                                local: false,
                                art: tr.thumbs.first().map(|th| th.url.clone()),
                                duration: tr.duration,
                                uri: None,
                            }
                        }).collect();
                        self.apply(Action::PlaySpotifyPlaylist(sp_tracks, i));
                        return;
                    }
                }
                // Play buttons and rows live on the page they play from.
                let station = if let Page::Radio(id) = &self.page { Some(id.clone()) } else { None };
                if let Page::Playlist(id) = &self.page {
                    let id = id.clone();
                    self.bump_playlist_mru(&id);
                }
                self.queue_source = match &self.page {
                    Page::Album(id) => Some(Target::Album(id.clone())),
                    Page::Playlist(id) => Some(Target::Playlist(id.clone())),
                    Page::Library(LibTab::Songs) => Some(Target::Playlist(LIKED_MUSIC.into())),
                    Page::Artist(id) => Some(Target::Artist(id.clone())),
                    _ => None,
                };
                // All of a playlist that's still coming in, in order or shuffled: the rest follows.
                let fill = self.page_list().filter(|id| self.receiving(id)).and_then(|id| {
                    let o = self.opened(id).filter(|o| o.c.tracks.len() == tracks.len())?;
                    let sort = self.list_sorts.get(id).copied().unwrap_or_default();
                    let shuffled = sort.order(&o.c.tracks).into_iter().zip(&tracks).any(|(a, b)| o.c.tracks[a].id != b.id);
                    Some(QueueFill { id: id.to_owned(), load: o.load, shuffled, sort, ran_out: false })
                });
                self.play_from(tracks, i, fill, station);
            }
            Action::TogglePlay => self.toggle(),
            Action::ShuffleToggle => self.toggle_shuffle(),
            Action::PlayRandomSong => self.play_random_song(),
            Action::ToggleDetails => {
                if !self.details_open {
                    self.details_open = true;
                    self.right_tab = RightTab::Details;
                    self.queue_open = false;
                } else if self.right_tab == RightTab::Details {
                    self.details_open = false;
                } else {
                    self.right_tab = RightTab::Details;
                }
            }
            Action::ToggleFriends => {
                if !self.details_open {
                    self.details_open = true;
                    self.right_tab = RightTab::Friends;
                    self.queue_open = false;
                    self.refresh_friend_activity(false);
                } else if self.right_tab == RightTab::Friends {
                    self.details_open = false;
                } else {
                    self.right_tab = RightTab::Friends;
                    self.refresh_friend_activity(false);
                }
            }
            Action::FriendActivityLoaded(res) => {
                self.friend_activity_loading = false;
                match res {
                    Ok(mut friends) => {
                        friends.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
                        self.friend_activity = friends;
                        self.friend_activity_error = None;
                    }
                    Err(e) => {
                        self.friend_activity_error = Some(e);
                    }
                }
            }
            Action::StartTwoWayLikedSync(manual) => {
                if self.two_way_syncing {
                    if manual {
                        self.toast("Spotify Sync is already running in background...");
                    }
                    return;
                }
                if !self.logged_in {
                    if manual {
                        self.toast("Sign in to YouTube Music first");
                    }
                    return;
                }
                if self.transfer.cookie().is_none() {
                    if manual {
                        self.toast("Sign in to Spotify in Library -> Spotify first");
                    }
                    return;
                }
                self.two_way_syncing = true;
                let xfer = self.transfer.clone();
                let api = self.backend.api();
                let bg_actions = self.bg_actions.clone();
                let b = self.backend.clone();
                self.backend.spawn(async move {
                    let res = xfer.sync_likes_two_way(&api).await.map_err(|e| format!("{e:#}"));
                    bg_actions.lock().unwrap().push(Action::TwoWayLikedSyncFinished(manual, res));
                    b.wake();
                });
            }
            Action::TwoWayLikedSyncFinished(manual, res) => {
                self.two_way_syncing = false;
                match res {
                    Ok(r) => {
                        if !r.added_ytm.is_empty() {
                            self.set_liked(&r.added_ytm, true);
                        }
                        if !r.removed_ytm.is_empty() {
                            self.set_liked(&r.removed_ytm, false);
                        }
                        if manual {
                            self.toast(format!(
                                "Liked Songs synced (+{} / -{} in BitChord, {} on Spotify)",
                                r.added_ytm.len(),
                                r.removed_ytm.len(),
                                r.changed_sp
                            ));
                        }
                    }
                    Err(e) => {
                        log::warn!("Spotify 2-way sync failed: {e}");
                        if manual {
                            self.toast(format!("Spotify Sync failed: {e}"));
                        }
                    }
                }
            }
            Action::ToggleDevices => {
                self.devices_open = !self.devices_open;
                if self.devices_open {
                    self.connect.scan();
                }
            }
            Action::ConnectEvent(ev) => {
                use crate::connect::ConnectEvent;
                match ev {
                    ConnectEvent::Load { tracks, index, position_ms, playing, repeat, shuffle } => {
                        let list: Vec<Track> = tracks
                            .into_iter()
                            .map(|ct| Track {
                                id: ct.id,
                                title: ct.title,
                                artists: ct
                                    .artist
                                    .map(|name| vec![crate::model::Link { id: ct.artist_id, name }])
                                    .unwrap_or_default(),
                                album: ct.album.map(|name| crate::model::Link { id: ct.album_id, name }),
                                duration: ct.duration_ms.map(|ms| (ms / 1000) as u32),
                                thumbs: ct
                                    .thumbnail
                                    .map(|url| vec![crate::model::Thumb { url, width: 544, height: 544 }])
                                    .unwrap_or_default(),
                                track_nr: None,
                                plays: None,
                                music_video: ct.video.unwrap_or(false),
                            })
                            .collect();
                        if !list.is_empty() {
                            if let Some(sh) = shuffle {
                                self.queue.shuffle = sh;
                            }
                            if let Some(rep) = repeat {
                                self.queue.repeat = match rep.as_str() {
                                    "all" => super::queue::Repeat::All,
                                    "one" => super::queue::Repeat::One,
                                    _ => super::queue::Repeat::Off,
                                };
                            }
                            let idx = index.min(list.len().saturating_sub(1));
                            self.queue_source = None;
                            self.play_list(list, idx);
                            if position_ms > 500 {
                                self.seek_to(Duration::from_millis(position_ms));
                            }
                            if !playing && self.playing() {
                                self.toggle();
                            }
                            self.toast("Playing from phone");
                        }
                    }
                    ConnectEvent::Control { action, position_ms, index, volume, repeat, shuffle } => {
                        match action.as_str() {
                            "play" => {
                                if !self.playing() {
                                    self.toggle();
                                }
                            }
                            "pause" => {
                                if self.playing() {
                                    self.toggle();
                                }
                            }
                            "next" => self.next(),
                            "previous" => self.prev(),
                            "seek" => {
                                if let Some(ms) = position_ms {
                                    self.seek_to(Duration::from_millis(ms));
                                }
                            }
                            "jump" => {
                                if let Some(idx) = index
                                    && idx < self.queue.tracks.len()
                                {
                                    self.queue.index = Some(idx);
                                    self.play_current();
                                }
                            }
                            "volume" => {
                                if let Some(v) = volume {
                                    self.audio.set_volume(v.clamp(0.0, 1.0));
                                }
                            }
                            "shuffle" => {
                                if let Some(sh) = shuffle {
                                    if self.queue.shuffle != sh {
                                        self.toggle_shuffle();
                                    }
                                } else {
                                    self.toggle_shuffle();
                                }
                            }
                            "repeat" => {
                                if let Some(rep) = repeat {
                                    self.queue.repeat = match rep.as_str() {
                                        "all" => super::queue::Repeat::All,
                                        "one" => super::queue::Repeat::One,
                                        _ => super::queue::Repeat::Off,
                                    };
                                }
                            }
                            "stop" => {
                                if self.playing() {
                                    self.toggle();
                                }
                            }
                            _ => {}
                        }
                    }
                    ConnectEvent::Release { stop } => {
                        if stop && self.playing() {
                            self.toggle();
                        }
                    }
                    ConnectEvent::Favorite { id, liked } => {
                        if let Some(t) = self.current().filter(|t| t.id == id).cloned() {
                            self.set_liked(std::slice::from_ref(&t), liked);
                            self.backend.request(Req::Like { video_id: t.id, like: liked });
                        }
                    }
                    ConnectEvent::Toast(msg) => self.toast(msg),
                }
            }
            Action::AddToStation(t) => {
                if from_spotify(&t) {
                    self.find_then(t, Action::AddToStation);
                } else if self.stations.is_empty() {
                    self.new_station(t, Vec::new());
                } else {
                    self.dialog = Some(Dialog::PickStation(t));
                }
            }
            Action::NewStation(t) => self.new_station(t, Vec::new()),
            Action::SaveAutoplay => self.save_autoplay(),
            Action::PlayStation(id) => self.request_station(&id, true),
            Action::StationAdd(id, track) if from_spotify(&track) => self.find_then(track, move |hit| Action::StationAdd(id, hit)),
            Action::StationAdd(id, track) => {
                let title = track.title.clone();
                if let Some(s) = self.stations.iter_mut().find(|s| s.id == id) {
                    let added = s.add_seed(track);
                    let name = s.name.clone();
                    self.save_stations();
                    if added {
                        self.repick(&id);
                    }
                    self.toast(if added { format!("\"{title}\" now shapes {name}") } else { format!("\"{title}\" already shapes {name}") });
                }
            }
            Action::StationRemove(id, track_id) => {
                if let Some(s) = self.stations.iter_mut().find(|s| s.id == id)
                    && s.remove_seed(&track_id)
                {
                    self.save_stations();
                    self.repick(&id);
                }
            }
            Action::StationBlock(id, track_id) => {
                if let Some(s) = self.stations.iter_mut().find(|s| s.id == id) {
                    s.block(&track_id);
                    self.save_stations();
                    // Nor later in this queue.
                    if self.active_station.as_deref() == Some(id.as_str())
                        && let Some(cur) = self.queue.index
                        && let Some(i) = self.queue.tracks.iter().skip(cur + 1).position(|t| t.id == track_id)
                    {
                        self.queue.remove(cur + 1 + i);
                    }
                    self.toast("This station won't play it again");
                }
            }
            Action::RenameStation(id, name) => {
                let name = name.trim();
                if !name.is_empty()
                    && let Some(s) = self.stations.iter_mut().find(|s| s.id == id)
                {
                    s.name = name.to_owned();
                    self.save_stations();
                }
                self.station_rename = None;
            }
            Action::StationLook(id, look) => {
                if let Some(s) = self.stations.iter_mut().find(|s| s.id == id) {
                    s.look = look;
                    self.save_stations();
                }
            }
            Action::DeleteStation(id) => {
                self.stations.retain(|s| s.id != id);
                self.save_stations();
                if self.active_station.as_deref() == Some(id.as_str()) {
                    self.active_station = None;
                }
                if matches!(&self.page, Page::Radio(pid) if pid == &id) {
                    self.go(Page::Home);
                }
                self.toast("Station deleted");
            }
            Action::ConnectHandoffToPhone => {
                let tracks: Vec<crate::connect::ConnectTrack> = self
                    .queue
                    .tracks
                    .iter()
                    .map(|t| crate::connect::ConnectTrack {
                        id: t.id.clone(),
                        title: t.title.clone(),
                        artist: (!t.artists.is_empty()).then(|| t.artist_line()),
                        artist_id: t.artists.first().and_then(|a| a.id.clone()),
                        album: t.album.as_ref().map(|a| a.name.clone()),
                        album_id: t.album.as_ref().and_then(|a| a.id.clone()),
                        duration_ms: t.duration.map(|s| u64::from(s) * 1000),
                        thumbnail: t.thumbs.last().or_else(|| t.thumbs.first()).map(|th| th.url.clone()),
                        explicit: None,
                        video: Some(t.music_video),
                    })
                    .collect();
                if tracks.is_empty() {
                    self.toast("Nothing playing to hand off");
                    return;
                }
                let index = self.queue.index.unwrap_or(0);
                let position_ms = self.audio.status.position_smooth().as_millis() as u64;
                let playing = self.playing();
                let repeat = match self.queue.repeat {
                    super::queue::Repeat::Off => "off",
                    super::queue::Repeat::All => "all",
                    super::queue::Repeat::One => "one",
                }
                .to_owned();
                if playing {
                    self.toggle();
                }
                self.connect.send(crate::connect::SessionMsg::Load {
                    tracks,
                    index,
                    position_ms,
                    playing,
                    repeat: Some(repeat),
                    shuffle: Some(self.queue.shuffle),
                });
                self.toast("Handed off playback to phone");
            }
            Action::Toast(msg) => self.toast(msg),
            Action::PlaySpotify(t) => {
                let cache_key = format!("{} - {}", t.name.to_lowercase(), t.artists.join(", ").to_lowercase());
                let cached = self.spotify_cache.lock().unwrap().get(&cache_key).cloned();
                if let Some(hit) = cached {
                    self.queue_source = None;
                    self.play_list(vec![hit], 0);
                } else {
                    let api = self.backend.api();
                    let cache = self.spotify_cache.clone();
                    let bg_actions = self.bg_actions.clone();
                    let b = self.backend.clone();
                    self.backend.spawn(async move {
                        if let Some(hit) = crate::transfer::match_spotify_track(&api, &t).await {
                            cache.lock().unwrap().insert(cache_key, hit.clone());
                            bg_actions.lock().unwrap().push(Action::Play(vec![hit], 0));
                            b.wake();
                        } else {
                            bg_actions.lock().unwrap().push(Action::Toast(format!("Spotify: \"{}\" not found on YouTube", t.name)));
                            b.wake();
                        }
                    });
                }
            }
            Action::SpotifySearchResults { query, tracks, playlists } => {
                if query == self.search_synced || self.search_text.trim() == query {
                    self.spotify_search = Some((query, tracks, playlists));
                    self.spotify_search_loading = false;
                }
            }
            Action::OpenSpotifyPlaylist(entry) => {
                let id = entry.source.id().to_owned();
                self.spotify_entries.insert(id.clone(), entry.clone());
                self.spotify_selected = Some((entry.clone(), None, true));
                let xfer = self.transfer.clone();
                let b = self.backend.clone();
                let slot = self.spotify_loaded_playlist.clone();
                let src = entry.source.clone();
                xfer.fetch_spotify_playlist(&b, src.clone(), move |res| {
                    *slot.lock().unwrap() = Some((src, res));
                });
                self.go(Page::SpotifyPlaylist(id));
            }
            Action::PlayMatchedFirst(src, hit) => {
                self.queue_source = src;
                self.active_station = None;
                self.station_pending = None;
                if self.queue.replace(vec![hit], 0, None) {
                    self.play_pending = None;
                    self.radio_pending = false;
                    self.play_current();
                }
            }
            Action::EnqueueMatched(play_gen, t) => {
                if self.spotify_play_gen == play_gen {
                    let start = self.queue.enqueue(t);
                    if start {
                        self.play_current();
                    }
                }
            }
            Action::SpotifyMatchingDone(play_gen) => {
                if self.spotify_play_gen == play_gen {
                    self.spotify_matching = false;
                }
            }
            Action::PlaySpotifyPlaylist(tracks, start_index) => {
                if tracks.is_empty() || start_index >= tracks.len() {
                    return;
                }
                self.spotify_play_gen = self.spotify_play_gen.wrapping_add(1);
                let play_gen = self.spotify_play_gen;
                let src = self.spotify_selected.as_ref().map(|(e, _, _)| Target::Playlist(format!("sp:{}", e.source.id())))
                    .or_else(|| self.play_pending.as_ref().map(|(t, _)| t.clone()));
                self.queue_source = src.clone();
                let first_t = tracks[start_index].clone();
                let cache_key = format!("{} - {}", first_t.name.to_lowercase(), first_t.artists.join(", ").to_lowercase());
                let cached = self.spotify_cache.lock().unwrap().get(&cache_key).cloned();
                let api = self.backend.api();
                let cache = self.spotify_cache.clone();
                let bg_actions = self.bg_actions.clone();
                let b = self.backend.clone();

                let mut rest_indices: Vec<usize> = if self.queue.shuffle {
                    let mut idxs: Vec<usize> = (0..tracks.len()).filter(|&idx| idx != start_index).collect();
                    super::shuffle(&mut idxs);
                    idxs
                } else {
                    ((start_index + 1)..tracks.len()).collect()
                };
                rest_indices.truncate(100);
                let rest_tracks: Vec<crate::transfer::spotify::Track> = rest_indices.into_iter().map(|idx| tracks[idx].clone()).collect();
                self.spotify_matching = !rest_tracks.is_empty();

                if let Some(hit) = &cached {
                    self.queue.replace(vec![hit.clone()], 0, None);
                    self.play_pending = None;
                    self.radio_pending = false;
                    self.play_current();
                }

                self.backend.spawn(async move {
                    if cached.is_none() {
                        if let Some(hit) = crate::transfer::match_spotify_track(&api, &first_t).await {
                            cache.lock().unwrap().insert(cache_key, hit.clone());
                            bg_actions.lock().unwrap().push(Action::PlayMatchedFirst(src, hit));
                            b.wake();
                        }
                    }

                    // Background pre-match remaining tracks to fill the queue
                    for t in &rest_tracks {
                        let k = format!("{} - {}", t.name.to_lowercase(), t.artists.join(", ").to_lowercase());
                        let matched = {
                            let guard = cache.lock().unwrap();
                            guard.get(&k).cloned()
                        };
                        let hit = match matched {
                            Some(h) => Some(h),
                            None => {
                                if let Some(h) = crate::transfer::match_spotify_track(&api, t).await {
                                    cache.lock().unwrap().insert(k, h.clone());
                                    Some(h)
                                } else {
                                    None
                                }
                            }
                        };
                        if let Some(h) = hit {
                            bg_actions.lock().unwrap().push(Action::EnqueueMatched(play_gen, h));
                            b.wake();
                        }
                    }
                    bg_actions.lock().unwrap().push(Action::SpotifyMatchingDone(play_gen));
                    b.wake();
                });
            }
            Action::TransferPick(t) => transfer::use_pick(self, t),
            // Kept already: at once. A playlist that isn't starts with its first page.
            Action::ToggleShuffle => self.toggle_shuffle(),
            Action::PlayCollection(Target::Album(id) | Target::Playlist(id), shuffle) if self.opened(&id).is_some() => {
                if self.page == Page::Playlist(id.clone()) || matches!(&self.opened(&id), Some(o) if !o.c.is_album) {
                    self.bump_playlist_mru(&id);
                }
                self.play_opened(id, shuffle);
            }
            Action::PlayCollection(target, shuffle) => {
                if let Target::Playlist(id) = &target {
                    self.bump_playlist_mru(id);
                }
                if self.queue_source.as_ref() != Some(&target) {
                    self.queue_source = None;
                }
                self.play_pending = Some((target.clone(), shuffle));
                match target {
                    Target::Playlist(id) => {
                        if let Some(sp_id) = id.strip_prefix("sp:") {
                            let entry = crate::transfer::spotify::Entry {
                                name: "Spotify Playlist".to_string(),
                                owner: "Spotify".to_string(),
                                count: None,
                                art: None,
                                source: crate::transfer::spotify::Source::Playlist(sp_id.to_string()),
                            };
                            let xfer = self.transfer.clone();
                            let b = self.backend.clone();
                            let b_wake = self.backend.clone();
                            let bg_actions = self.bg_actions.clone();
                            xfer.fetch_spotify_playlist(&b, entry.source.clone(), move |res| {
                                if let Ok(p) = res {
                                    bg_actions.lock().unwrap().push(Action::PlaySpotifyPlaylist(p.tracks, 0));
                                    b_wake.wake();
                                }
                            });
                        } else {
                            self.load_list(&id, false, false);
                        }
                    }
                    target => self.backend.request(Req::PlayCollection { target }),
                }
            }
            Action::Open(Target::Song(t)) | Action::Radio(t) => {
                if t.id.starts_with("sp:") || t.id.starts_with("spotify:") {
                    let st = crate::transfer::spotify::Track {
                        name: t.title.clone(),
                        artists: t.artists.iter().map(|a| a.name.clone()).collect(),
                        local: false,
                        art: t.thumbs.first().map(|th| th.url.clone()),
                        duration: t.duration,
                        uri: None,
                    };
                    self.apply(Action::PlaySpotify(st));
                    return;
                }
                self.queue_source = None;
                self.play_list(vec![t.clone()], 0);
                if !self.radio_pending {
                    self.radio_pending = true;
                    self.backend.request(Req::Radio { song_of: self.song_of(&t), seed: t.id });
                }
            }
            Action::Open(Target::Album(id)) => self.go(Page::Album(id)),
            Action::OpenAlbumOf(t) => match t.album.as_ref().and_then(|a| a.id.clone()) {
                Some(id) => self.go(Page::Album(id)),
                None => {
                    self.album_pending = Some((t.id.clone(), self.page.clone()));
                    self.backend.request(Req::AlbumOf(t));
                }
            },
            Action::Open(Target::Playlist(id)) => {
                if let Some(sp_id) = id.strip_prefix("sp:") {
                    let entry = {
                        let acc = self.transfer.account.lock().unwrap();
                        if let crate::transfer::Account::SignedIn { library, .. } = &*acc {
                            library.iter().find(|e| e.source.id() == sp_id).cloned()
                        } else {
                            None
                        }
                    }.unwrap_or_else(|| crate::transfer::spotify::Entry {
                        name: "Spotify Playlist".to_string(),
                        owner: "Spotify".to_string(),
                        count: None,
                        art: None,
                        source: crate::transfer::spotify::Source::Playlist(sp_id.to_string()),
                    });
                    self.apply(Action::OpenSpotifyPlaylist(entry));
                } else {
                    self.go(Page::Playlist(id));
                }
            }
            Action::Open(Target::Artist(id)) => self.go(Page::Artist(id)),
            Action::PlayNext(t) => {
                self.queue.pinned.insert(t.id.clone());
                let start = self.queue.play_next(t);
                self.toast("Playing next");
                if start {
                    self.play_current();
                } else {
                    self.prefetch_next();
                }
            }
            Action::Enqueue(t) => {
                self.queue.pinned.insert(t.id.clone());
                let start = self.queue.enqueue(t);
                self.toast("Added to queue");
                if start {
                    self.play_current();
                }
            }
            Action::Go(p) => self.go(p),
            Action::QueueJump(i) => {
                self.play_pending = None;
                self.queue.index = Some(i);
                self.play_current();
            }
            Action::QueueRemove(i) => self.queue.remove(i),
            Action::QueueMove(from, to) => {
                if let Some(t) = self.queue.tracks.get(from) {
                    self.queue.pinned.insert(t.id.clone());
                }
                self.queue.move_track(from, to);
            }
            Action::QueueInsert(idx, t) => {
                self.queue.pinned.insert(t.id.clone());
                if self.queue.tracks.is_empty() || self.queue.index.is_none() {
                    let start = self.queue.enqueue(t);
                    self.toast("Added to queue");
                    if start {
                        self.queue_source = None;
                        self.play_current();
                    }
                } else {
                    let pos = idx.min(self.queue.tracks.len());
                    self.queue.tracks.insert(pos, t);
                    if let Some(cur) = self.queue.index
                        && pos <= cur
                    {
                        self.queue.index = Some(cur + 1);
                    }
                    if let Some(rs) = &mut self.queue.radio_start
                        && pos <= *rs
                    {
                        *rs += 1;
                    }
                    let is_next = self.queue.index.is_some_and(|cur| pos == cur + 1);
                    self.toast(if is_next { "Playing next" } else { "Added to queue" });
                    if is_next {
                        self.prefetch_next();
                    }
                }
            }
            Action::ViewQueue => {
                if self.np_open {
                    self.np_tab = NpTab::UpNext;
                } else {
                    self.queue_open = true;
                }
            }
            Action::Seek(secs) => {
                self.seek_to(Duration::from_secs_f32(secs.max(0.0)));
                self.lyric_view.resume();
            }
            Action::Like(t, like) => {
                if !self.logged_in {
                    self.toast("Sign in to like songs");
                    return;
                }
                // Optimistic: update the like state and the cached Liked songs list now.
                self.set_liked(std::slice::from_ref(&t), like);
                self.backend.request(Req::Like { video_id: t.id.clone(), like });

                // Also sync like/unlike to Spotify in the background if connected!
                let xfer = self.transfer.clone();
                let yt_id = t.id.clone();
                let title = t.title.clone();
                let artist = t.artists.first().map(|a| a.name.clone()).unwrap_or_default();
                self.backend.spawn(async move {
                    xfer.sync_like_to_spotify(&yt_id, &title, &artist, like).await;
                });
            }
            Action::LikeMany(tracks, like) => {
                if !self.logged_in {
                    self.toast("Sign in to like songs");
                    return;
                }
                let tracks: Vec<Track> = tracks.into_iter().filter(|t| self.liked.contains(&t.id) != like).collect();
                if tracks.is_empty() { return; }
                if like {
                    self.set_liked(&tracks, true);
                } else {
                    // Unlikes go a few a second (YouTube Music drops faster ones): each song
                    // leaves the list when its unlike goes through, not all at once.
                    self.unliking.extend(tracks.iter().map(|t| (t.id.clone(), t.clone())));
                }
                if tracks.len() > 10 {
                    // One at a time, then checked: a few hundred take a few minutes.
                    self.toast(format!("{} {} songs…", if like { "Liking" } else { "Removing likes from" }, tracks.len()));
                }
                self.backend.request(Req::LikeMany { video_ids: tracks.into_iter().map(|t| t.id).collect(), like });
            }
            Action::Dislike(t) => {
                if !self.logged_in { self.toast("Sign in to rate songs"); return; }
                self.set_liked(std::slice::from_ref(&t), false);
                self.backend.request(Req::Dislike(t.id));
            }
            Action::BlockTrack(t) => self.block_track(t),
            Action::BlockArtist(id, name) => self.block_artist(id, name),
            Action::ReportAiArtist(id, name) => {
                self.block_artist(id.clone(), name.clone());
                let title_enc: String = url::form_urlencoded::byte_serialize(format!("[AI Artist] {name}").as_bytes()).collect();
                let body_enc: String = url::form_urlencoded::byte_serialize(
                    format!("Artist Name: {name}\nYouTube Music / Channel ID: `{id}`\n\nReported via BitChord PC.").as_bytes(),
                )
                .collect();
                let issue_url = format!("https://github.com/CennoxX/spotify-ai-blocker/issues/new?title={title_enc}&body={body_enc}");
                crate::lastfm::open_browser(&issue_url);
                self.toast(format!("Blocked \"{name}\" & opened AI-blocker report"));
            }
            Action::UnblockTrack(id) => self.unblock_track(&id),
            Action::UnblockArtist(id) => self.unblock_artist(&id),
            Action::Share(target) => {
                self.share_pending = Some(share_url(&target));
                self.toast("Link copied");
            }
            Action::Download(track) => {
                self.toast(format!("Downloading \u{201c}{}\u{201d}", track.title));
                self.active_downloads += 1;
                // The song version playing for a music video: that video plays the file too.
                let for_video = if self.playing_as().is_some_and(|s| s.id == track.id) { self.current_id().map(str::to_owned) } else { None };
                self.backend.request(Req::Download { track, for_video });
            }
            Action::DownloadAll(tracks) => {
                let missing: Vec<Track> = tracks
                    .into_iter()
                    .filter(|t| crate::downloads::path(&t.id).is_none())
                    .collect();
                if missing.is_empty() {
                    self.toast("All songs are already downloaded");
                } else {
                    let n = missing.len();
                    self.toast(format!("Downloading {n} {}…", if n == 1 { "song" } else { "songs" }));
                    for track in missing {
                        self.active_downloads += 1;
                        self.backend.request(Req::Download { track, for_video: None });
                    }
                }
            }
            Action::AddToPlaylist(tracks) => {
                if self.logged_in {
                    self.pick_seq = self.pick_seq.wrapping_add(1);
                    self.dialog = Some(Dialog::PickPlaylist(tracks));
                } else {
                    self.toast("Sign in to edit playlists");
                }
            }
            Action::AddTrackToPlaylist(playlist_id, track) => {
                if !self.logged_in {
                    self.toast("Sign in to edit playlists");
                    return;
                }
                let pl_name = self.library.as_ref()
                    .and_then(|l| l.playlists.iter().find(|c| matches!(&c.target, Target::Playlist(id) if id == &playlist_id)))
                    .map(|c| c.title.as_str())
                    .unwrap_or("playlist");
                self.toast(format!("Added \u{201c}{}\u{201d} to {}", track.title, pl_name));
                self.backend.request(Req::AddToPlaylist { playlist_id, video_ids: vec![track.id] });
            }
            Action::RemoveFromPlaylist(mut rows) => {
                let Some(c) = self.current_collection().filter(|c| c.owned && !c.is_album) else { return };
                rows.sort_unstable();
                rows.dedup();
                rows.retain(|&i| c.set_ids.get(i).is_some_and(Option::is_some));
                if rows.is_empty() {
                    self.toast("YouTube Music didn't say where these songs are in the playlist. Reload it and try again.");
                    return;
                }
                let items: Vec<(String, String)> = rows.iter().map(|&i| (c.tracks[i].id.clone(), c.set_ids[i].clone().unwrap_or_default())).collect();
                let playlist = c.id.clone();
                // Optimistic: drop the rows now; the playlist reloads once YouTube confirms.
                c.remove_rows(&rows);
                log::debug!("list {playlist}: removing {} entries", items.len());
                self.lists.edits.remove(&playlist, items.iter().map(|(_, set)| set.clone()));
                self.selection.clear();
                self.backend.request(Req::RemoveFromPlaylist { playlist_id: playlist, items });
            }
            Action::NewPlaylist(tracks) => {
                if self.logged_in { self.dialog = Some(Dialog::NewPlaylist { title: String::new(), tracks }); }
                else { self.toast("Sign in to create playlists"); }
            }
            Action::EditPlaylist => {
                if let Some(c) = self.current_collection().filter(|c| !c.is_album) {
                    self.dialog = Some(Dialog::EditPlaylist {
                        id: c.id.clone(), title: c.title.clone(), description: c.description.clone().unwrap_or_default(), privacy: None,
                    });
                }
            }
            Action::Collaborate => {
                if let Some(id) = self.current_collection().filter(|c| !c.is_album && c.owned).map(|c| c.id.clone()) {
                    self.backend.request(Req::Collaboration(id.clone()));
                    self.dialog = Some(Dialog::Collaborate { id, info: None, busy: true, confirm_off: false });
                }
            }
            Action::DeletePlaylist => {
                if let Some(c) = self.current_collection().filter(|c| !c.is_album) {
                    self.dialog = Some(Dialog::ConfirmDelete { id: c.id.clone(), title: c.title.clone() });
                }
            }
            Action::SaveCollection(id, save) => {
                if self.logged_in { self.backend.request(Req::SaveCollection { id, save }); }
                else { self.toast("Sign in to save to library"); }
            }
            Action::HomeChip(params) => {
                self.home_loading = true;
                if let Some(h) = &mut self.home {
                    h.shelves.clear();
                    for c in &mut h.chips {
                        c.selected = false;
                    }
                }
                self.backend.request(Req::Home(params));
            }
            Action::OpenNowPlaying(open) => {
                if self.current().is_some() {
                    self.np_open = open;
                }
            }
            Action::Mini(on) => self.mini.request(on),
            Action::RevertQuality => {
                // Mark the playing stream's id (a song version differs from the listed id)
                // so resolve skips hi-res for it, then replay at the same position.
                let listed = self.current_id().map(str::to_owned);
                let playing = self.playing_track().map(|t| t.id.clone()).or(listed.clone());
                let Some(id) = playing else { return };
                let at = self.audio.status.position();
                self.backend.revert_quality(&id);
                if let Some(listed) = listed.filter(|l| l != &id) {
                    self.backend.revert_quality(&listed);
                }
                self.play_current_at(at, false);
            }
            Action::UpgradeQuality => {
                let listed = self.current_id().map(str::to_owned);
                let playing = self.playing_track().map(|t| t.id.clone()).or(listed.clone());
                let Some(id) = playing else { return };
                let at = self.audio.status.position();
                self.backend.upgrade_quality(&id);
                if let Some(listed) = listed.filter(|l| l != &id) {
                    self.backend.upgrade_quality(&listed);
                }
                self.play_current_at(at, false);
            }
        }
    }

    pub(super) fn shortcuts(&mut self, ctx: &egui::Context) {
        let typing = ctx.egui_wants_keyboard_input();
        // In a text box, Ctrl+arrows move the cursor by words (and lines) instead; on a
        // focused button or slider they still skip and change the volume.
        let editing = ctx.text_edit_focused();
        let i = ctx.input(|i| {
            let k = |key| !typing && i.key_pressed(key);
            let bare = |key| !typing && !editing && i.modifiers.is_none() && i.key_pressed(key);
            let ctrl = |key| !editing && i.modifiers.ctrl && i.key_pressed(key);
            (
                k(egui::Key::Space),
                i.pointer.button_pressed(egui::PointerButton::Extra1)
                    || (i.modifiers.alt && i.key_pressed(egui::Key::ArrowLeft)),
                i.pointer.button_pressed(egui::PointerButton::Extra2)
                    || (i.modifiers.alt && i.key_pressed(egui::Key::ArrowRight)),
                ctrl(egui::Key::ArrowRight),
                ctrl(egui::Key::ArrowLeft),
                bare(egui::Key::ArrowLeft),
                bare(egui::Key::ArrowRight),
                k(egui::Key::L),
                k(egui::Key::Q),
                k(egui::Key::F),
                i.key_pressed(egui::Key::Escape),
                ctrl(egui::Key::ArrowUp),
                ctrl(egui::Key::ArrowDown),
                // Once per press: holding it doesn't flip back and forth.
                i.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::M, pressed: true, repeat: false, modifiers, .. } if modifiers.ctrl)),
            )
        });
        let (space, back, fwd, next, prev, seek_back, seek_fwd, lyr, queue, full, esc, vol_up, vol_down, mini) = i;
        if mini {
            self.actions.push(Action::Mini(!self.mini.target()));
        }
        // The mini player has no pages or now playing to go to, nor does a window on
        // its way back until it's there.
        let (back, fwd, lyr, queue, full, esc) = if self.mini.busy() { (false, false, false, false, false, false) } else { (back, fwd, lyr, queue, full, esc) };
        if space {
            self.toggle();
        }
        if back {
            self.nav_back();
        }
        if fwd {
            self.nav_forward();
        }
        if next {
            self.next();
        }
        if prev {
            self.prev();
        }
        if (seek_back || seek_fwd) && self.current().is_some() {
            let pos = self.audio.status.position_smooth().as_secs_f32();
            let delta = if seek_fwd { 5.0 } else { -5.0 };
            self.actions.push(Action::Seek((pos + delta).max(0.0)));
        }
        if lyr && self.current().is_some() {
            self.np_open = true;
            self.np_tab = NpTab::Lyrics;
        }
        if queue && self.current().is_some() {
            self.np_open = true;
            self.np_tab = NpTab::UpNext;
        }
        if full && self.np_open {
            self.set_fullscreen(ctx, !self.fullscreen);
        }
        if esc {
            if self.fullscreen {
                self.set_fullscreen(ctx, false);
            } else {
                self.np_open = false;
            }
        }
        if vol_up || vol_down {
            let v = (self.audio.volume() + if vol_up { 0.05 } else { -0.05 }).clamp(0.0, 1.0);
            self.audio.set_volume(v);
        }
    }

    /// Into the mini player or back. Full screen ends first, a frame ahead.
    pub(super) fn set_mini(&mut self, ctx: &egui::Context, on: bool, now: f64) {
        if on == self.mini.active() {
            return;
        }
        if on && self.fullscreen {
            self.set_fullscreen(ctx, false);
            self.mini.request(true);
            return;
        }
        self.mini.toggle(ctx, now);
    }

    pub(super) fn set_fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        self.fullscreen = on;
        // Windows: in one step, without winit's unthemed-frame flash.
        if !crate::fullscreen::set(on) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
        }
        ctx.request_repaint();
    }
}

fn share_url(target: &Target) -> String {
    match target {
        Target::Song(t) => format!("https://music.youtube.com/watch?v={}", t.id),
        Target::Playlist(id) => format!("https://music.youtube.com/playlist?list={id}"),
        Target::Album(id) => format!("https://music.youtube.com/browse/{id}"),
        Target::Artist(id) => format!("https://music.youtube.com/channel/{id}"),
    }
}

#[cfg(test)]
mod share_tests {
    use super::*;

    #[test]
    fn shares_youtube_music_urls() {
        let song = Track { id: "abc123".into(), title: String::new(), artists: vec![], album: None, duration: None, thumbs: vec![], track_nr: None, plays: None, music_video: false };
        assert_eq!(share_url(&Target::Song(song)), "https://music.youtube.com/watch?v=abc123");
        assert_eq!(share_url(&Target::Playlist("PL123".into())), "https://music.youtube.com/playlist?list=PL123");
        assert_eq!(share_url(&Target::Album("MPRE123".into())), "https://music.youtube.com/browse/MPRE123");
        assert_eq!(share_url(&Target::Artist("UC123".into())), "https://music.youtube.com/channel/UC123");
    }
}
