//! The application UI: state, playback logic and the per-frame layout.
//!
//! Layout: animated album-art background (shader.rs) → sidebar, top bar and page
//! content → player bar → now-playing overlay (slides up) → toasts.

mod account;
mod actions;
mod collections;
pub mod details;
pub mod devices_dialog;
mod dev;
mod dialogs;
mod drops;
mod glyphs;
mod integrations;
mod jam;
mod karaoke;
mod lists;
mod lyric_prefs;
mod mini;
mod notes;
mod nowplaying;
mod pages;
pub mod playlist_sync;
mod playback;
mod queue;
mod responses;
mod shell;
mod sort;
mod station;
mod titlebar;
pub use titlebar::{custom as custom_titlebar, set_hwnd as set_titlebar_hwnd};
mod transfer;
mod widgets;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crossbeam_channel::Receiver;
use egui::{Color32, Ui};
use souvlaki::MediaControlEvent;

use crate::audio::{AudioEvent, AudioHandle};
use crate::backend::{ArtistPage, Backend, Explore, Library, Req, Resp, SearchResults};
use crate::lyrics::LyricsSet;
use crate::media::Media;
use crate::model::{Card, Chip, Shelf, Target, Track};
use crate::glass::LiquidGlass;
use crate::shader::Background;
use crate::theme;
use crate::water::Water;
use lists::{LIKED_MUSIC, Lists};
use queue::Queue;
use dev::{dev_pace, dev_screenshot, dev_var};
use dialogs::text_field;
pub use queue::Repeat;

/// Animated sleeves are off until the decoder is fixed: the surfacing call sites stay
/// in place, so turning this back on is all it takes to try again.
const MOTION_COVERS: bool = false;

#[derive(Clone, PartialEq, Hash, Debug)]
pub enum Page {
    Home,
    New,
    Library(LibTab),
    Search(String),
    Downloads,
    Album(String),
    Playlist(String),
    SpotifyPlaylist(String),
    Radio(String),
    Artist(String),
    Settings,
    /// Transfer from Spotify.
    Transfer,
    /// Listen together.
    Jam,
}

#[derive(Clone, Copy, PartialEq, Hash, Debug)]
pub enum LibTab {
    Playlists,
    Songs,
    Spotify,
    Albums,
    Artists,
    History,
    Uploads,
}

#[derive(Clone, Copy, PartialEq)]
pub enum NpTab {
    Lyrics,
    UpNext,
    /// Neither panel: just the artwork.
    Art,
}

/// User intents collected while drawing; applied after the frame's UI pass.
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum RightTab {
    #[default]
    Details,
    Friends,
}

pub enum Action {
    Play(Vec<Track>, usize),
    PlayCollection(Target, bool),
    ToggleShuffle,
    /// Click on a card: songs start a radio, everything else opens its page.
    Open(Target),
    /// The page of the album a song is on.
    OpenAlbumOf(Track),
    PlayNext(Track),
    Enqueue(Track),
    Radio(Track),
    Go(Page),
    QueueJump(usize),
    QueueRemove(usize),
    QueueMove(usize, usize),
    QueueInsert(usize, Track),
    /// Open up next (the player's) or the queue drawer (the bar's).
    ViewQueue,
    Seek(f32),
    Like(Track, bool),
    /// Like (or unlike) a selection of songs.
    LikeMany(Vec<Track>, bool),
    #[allow(dead_code)]
    Dislike(Track),
    Share(Target),
    AddToPlaylist(Vec<Track>),
    AddTrackToPlaylist(String, Track),
    /// Rows (indices into the open playlist) to take out of it.
    RemoveFromPlaylist(Vec<usize>),
    Download(Track),
    DownloadAll(Vec<Track>),
    NewPlaylist(Vec<Track>),
    EditPlaylist,
    /// The open playlist's collaboration settings.
    Collaborate,
    DeletePlaylist,
    SaveCollection(String, bool),
    #[allow(dead_code)]
    HomeChip(Option<String>),
    OpenNowPlaying(bool),
    /// Into the mini player (true) or back to the full window.
    Mini(bool),
    /// Play/pause what's already loaded (a card's button on the playing item).
    TogglePlay,
    /// Drop the hi-res stream and replay the current song from YouTube at the same spot.
    RevertQuality,
    /// Clear a quality revert and replay, asking hi-res sources again.
    UpgradeQuality,
    /// A song chosen on the search page as the Spotify transfer's match.
    TransferPick(Track),
    /// Toggle shuffle mode (on/off).
    #[allow(dead_code)]
    ShuffleToggle,
    /// Play a completely random song from library/trending.
    PlayRandomSong,
    /// Toggle Spotify-style Now Playing Details panel on right.
    ToggleDetails,
    /// Toggle Spotify Friend Activity panel on right.
    #[allow(dead_code)]
    ToggleFriends,
    /// Result of loading Spotify friend activity.
    FriendActivityLoaded(Result<Vec<crate::transfer::spotify::FriendActivity>, String>),
    /// Toggle Spotify Connect / Remote Control device modal.
    ToggleDevices,
    /// Play a single Spotify track matched to YouTube Music.
    PlaySpotify(crate::transfer::spotify::Track),
    /// Play a Spotify playlist starting at an index, matching tracks on the fly.
    PlaySpotifyPlaylist(Vec<crate::transfer::spotify::Track>, usize),
    /// Start playback of the first matched track from a collection without triggering single-track radio.
    PlayMatchedFirst(Option<Target>, Track),
    /// Enqueue a background-matched track for the active Spotify playback generation.
    EnqueueMatched(u64, Track),
    /// Mark background Spotify playlist matching as finished for the given generation.
    SpotifyMatchingDone(u64),
    /// Spotify search results loaded in background.
    SpotifySearchResults {
        query: String,
        tracks: Vec<crate::transfer::spotify::Track>,
        playlists: Vec<crate::transfer::spotify::Entry>,
    },
    /// Open a Spotify playlist by entry.
    OpenSpotifyPlaylist(crate::transfer::spotify::Entry),
    /// Display a floating toast banner with message.
    Toast(String),
    /// Block a song permanently (dislikes on YouTube and skips in playback).
    BlockTrack(Track),
    /// Block an artist permanently.
    BlockArtist(String, String),
    ReportAiArtist(String, String),
    /// Unblock a previously blocked track.
    #[allow(dead_code)]
    UnblockTrack(String),
    /// Unblock a previously blocked artist.
    UnblockArtist(String),
    /// Trigger 2-Way Liked Songs Sync between Spotify and YouTube Music (`true` = manual)
    StartTwoWayLikedSync(bool),
    /// Result of 2-way sync (`manual`, result)
    TwoWayLikedSyncFinished(bool, Result<crate::transfer::TwoWaySyncResult, String>),
    /// Event received from BitChord Connect (Android phone)
    ConnectEvent(crate::connect::ConnectEvent),
    /// Hand off current PC playback/queue to the connected BitChord phone
    ConnectHandoffToPhone,
    /// Ask which station a song should steer (or make a new one of it).
    AddToStation(Track),
    /// A new station based on a song.
    NewStation(Track),
    /// Save the autoplay that's running as a station.
    SaveAutoplay,
    PlayStation(String),
    /// Let a song help set a station's style.
    StationAdd(String, Track),
    /// Take a song out of the ones that set a station's style (station, song).
    StationRemove(String, String),
    /// Never play a song on a station again (station, song).
    StationBlock(String, String),
    RenameStation(String, String),
    DeleteStation(String),
    /// Station, and the style of its picture (None: whatever suits it).
    StationLook(String, Option<crate::sleeve::Style>),
}

enum Dialog {
    PickPlaylist(Vec<Track>),
    PickStation(Track),
    NewPlaylist { title: String, tracks: Vec<Track> },
    EditPlaylist { id: String, title: String, description: String, privacy: Option<String> },
    ConfirmDelete { id: String, title: String },
    /// `info` until it loads; `busy` while a change is on its way; `confirm_off` asks
    /// before turning collaboration off (that removes the collaborators).
    Collaborate { id: String, info: Option<crate::ytm::Collaboration>, busy: bool, confirm_off: bool },
}

/// Songs picked in a list for a batch action: Ctrl-click toggles one, Shift-click a range,
/// or the Select button makes every click pick.
#[derive(Default)]
pub struct Selection {
    /// The page the picks belong to; on any other page there are none.
    pub page: Option<Page>,
    /// Row indices into that page's list.
    pub rows: std::collections::BTreeSet<usize>,
    pub anchor: Option<usize>,
    /// Select mode: a plain click picks instead of playing.
    pub active: bool,
}

impl Selection {
    pub fn on(&self, page: &Page) -> bool {
        self.page.as_ref() == Some(page) && (self.active || !self.rows.is_empty())
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Start select mode on `page` with nothing picked yet.
    pub fn start(&mut self, page: &Page) {
        *self = Self { page: Some(page.clone()), active: true, ..Self::default() };
    }

    /// Toggle row `i`, or with `range` pick every row from the last one toggled to it.
    pub fn pick(&mut self, page: &Page, i: usize, range: bool) {
        if self.page.as_ref() != Some(page) {
            *self = Self { page: Some(page.clone()), ..Self::default() };
        }
        match self.anchor.filter(|_| range) {
            Some(a) => self.rows.extend(a.min(i)..=a.max(i)),
            None => {
                if !self.rows.remove(&i) {
                    self.rows.insert(i);
                }
                self.anchor = Some(i);
            }
        }
    }
}

pub struct HomeState {
    pub chips: Vec<Chip>,
    pub shelves: Vec<Shelf>,
    pub continuation: Option<String>,
    /// When the next shelves were requested (app time, s), while they load.
    pub loading_more: Option<f64>,
    pub picks_loading: bool,
    pub picks_expanded: bool,
}

pub struct Channels {
    pub resp_rx: Receiver<Resp>,
    pub audio_rx: Receiver<AudioEvent>,
    pub media_rx: Receiver<MediaControlEvent>,
}

/// Settings › Network's connection test: not run (`None`), running (`Some(None)`), or
/// its answer (works, message).
type ProxyTest = Option<Option<(bool, String)>>;

/// A thing opened from a search, shown on the search landing with its artwork.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct RecentSearch {
    /// The search it was clicked from.
    pub query: String,
    /// What was opened; `None` for entries saved by an earlier version, which only kept
    /// the query and open the search again.
    #[serde(default)]
    pub target: Option<Target>,
    pub title: String,
    pub subtitle: String,
    pub thumb: Option<String>,
    /// An artist, whose picture is round.
    pub round: bool,
}

/// A decoded motion sleeve, uploaded to a texture as frames arrive.
pub struct MotionView {
    motion: std::sync::Arc<crate::motion::Motion>,
    tex: Option<egui::TextureHandle>,
    seen: u64,
    /// The width this decoder was started at: a larger view replaces it once.
    width: u32,
}

impl MotionView {
    fn new(motion: std::sync::Arc<crate::motion::Motion>, width: u32) -> Self {
        Self { motion, tex: None, seen: 0, width }
    }

    /// The newest frame as a texture, once one has been decoded.
    fn texture(&mut self, ctx: &egui::Context) -> Option<&egui::TextureHandle> {
        if let Some((version, frame)) = self.motion.latest()
            && version != self.seen
        {
            self.seen = version;
            let image = egui::ColorImage::from_rgba_unmultiplied([frame.w, frame.h], &frame.rgba);
            match &mut self.tex {
                Some(tex) => tex.set(image, egui::TextureOptions::LINEAR),
                None => self.tex = Some(ctx.load_texture("apple-motion", image, egui::TextureOptions::LINEAR)),
            }
        }
        self.tex.as_ref()
    }
}

impl Drop for MotionView {
    fn drop(&mut self) {
        // Off screen: the decoder stops at its next frame instead of looping on.
        self.motion.stop();
    }
}

pub struct App {
    backend: Backend,
    audio: AudioHandle,
    ch: Channels,
    media: Option<Media>,
    discord: Option<crate::discord::Discord>,
    discord_enabled: bool,
    /// Last state sent to Discord, to send only real changes.
    discord_sent: Option<crate::discord::Presence>,
    /// The Last.fm account scrobbles go to; a sign-in in progress and its outcome.
    lastfm_user: Option<String>,
    lastfm_busy: Arc<AtomicBool>,
    lastfm_result: Arc<std::sync::Mutex<Option<Result<String, String>>>>,
    /// The play generation Last.fm last heard about, and whether it was scrobbled.
    scrobble: Option<(u64, bool)>,
    listenbrainz_user: Option<String>,
    listenbrainz_token_input: String,
    listenbrainz_busy: Arc<AtomicBool>,
    listenbrainz_result: Arc<std::sync::Mutex<Option<Result<String, String>>>>,
    lb_scrobble: Option<(u64, bool)>,
    /// Last session's song, restored paused: Play starts it from here.
    resume_at: Option<Duration>,
    /// That song came from another device's queue, so playing it here is a new play.
    resume_counts: bool,
    /// When something last played here (unix seconds), to tell whether another
    /// device has played since. When the cross-device queue was last asked for (`now`).
    listened_at: u64,
    queue_checked: Option<f64>,
    was_focused: bool,
    /// Album / playlist / artist the queue was started from, so its card shows pause.
    queue_source: Option<Target>,
    /// Asked to play (shuffled?) before its songs are here: a playlist's first page, or
    /// an album's or artist's songs (`Req::PlayCollection`).
    play_pending: Option<(Target, bool)>,
    bg: Option<Background>,
    /// What stations' pages have behind them instead, in which style, and where on the
    /// page the record was last.
    water: Option<Water>,
    station_bg: crate::water::Style,
    record_at: egui::Pos2,
    pub(super) glass: Option<LiquidGlass>,

    // navigation
    page: Page,
    back: Vec<Page>,
    forward: Vec<Page>,
    page_changed: f64,
    loading: bool,
    /// The current page's request failed with nothing cached: show a retry, not a skeleton.
    load_failed: bool,
    search_text: String,
    /// The route query the box was last filled from, so clearing it isn't undone.
    search_synced: String,
    /// Past searches, newest first, for the search landing.
    recent_searches: Vec<RecentSearch>,
    /// A search whose results are on screen, waiting for the first result to be opened.
    search_pending: bool,
    suggestions: (String, Vec<crate::ytm::Suggestion>),
    /// Up to 32 query results, oldest first, scoped to the current suggestion round.
    suggest_cache: VecDeque<(String, Vec<crate::ytm::Suggestion>)>,
    /// The suggestion picked with the arrow keys, which Enter searches.
    suggest_sel: Option<usize>,
    /// Bumped when a past search is removed or the account changes: suggestions
    /// requested before that are dropped when they arrive, rather than bring it back.
    suggest_round: u64,
    /// Removals sent and not yet confirmed: the list is asked for again once they're done.
    forgets_pending: u32,
    suggest_due: Option<f64>,
    search_due: Option<f64>,

    // page data
    home: Option<HomeState>,
    home_loading: bool,
    home_retry_at: Option<std::time::Instant>,
    home_retries: u8,
    explore: Option<Explore>,
    search: Option<SearchResults>,
    /// Albums and playlists opened lately, so going back to one shows it at once (and
    /// refreshes it quietly), and their loads under way.
    lists: Lists,
    artist: Option<ArtistPage>,
    library: Option<Library>,
    /// When the library was last requested; the sidebar spinner gives up after a while.
    library_requested: std::time::Instant,
    history: Option<Vec<Track>>,
    uploads: Option<Vec<Track>>,
    /// Files chosen in the upload dialog, handed over from its thread.
    picked_uploads: Arc<std::sync::Mutex<Option<Vec<std::path::PathBuf>>>>,
    liked: HashSet<String>,
    /// Songs whose unlike is queued and hasn't gone through yet.
    unliking: HashMap<String, Track>,
    selection: Selection,
    account_name: Option<String>,
    account_avatar: Option<String>,
    /// The signed-in account's channels and which one is used, once Settings asked.
    channels: Option<crate::backend::Channels>,
    /// When they were last asked for (`ui.input` time).
    channels_asked: Option<f64>,
    /// The channel being switched to, named for the toast once it's done.
    switching_to: Option<String>,
    /// Last launch's playlists, shown in the sidebar until the library arrives.
    sidebar_cache: Option<Vec<Card>>,

    // playback
    queue: Queue,
    generation: u64,
    buffering: bool,
    /// Unplayable songs skipped in a row; a run of them stops playback instead of
    /// racing through the queue.
    skip_streak: u32,
    /// Times the current song was reopened after its download failed.
    recoveries: u32,
    autoplay: bool,
    pub anti_ai_filter: bool,
    /// Turn loud tracks down to YouTube's loudness target.
    normalize: bool,
    log_volume: bool,
    high_quality: bool,
    /// Play an official music video as its song version when one is found.
    play_songs: bool,
    /// The song version playing in place of the current music video.
    playing_as: Option<PlayingAs>,
    /// The output device picked in settings (cpal's id and its name, for when it's not
    /// connected), and the devices last listed there.
    output_device: Option<(String, String)>,
    output_devices: Vec<crate::audio::OutputDevice>,
    radio_pending: bool,
    /// The song whose album is being looked up to open it, and the page it was asked from.
    album_pending: Option<(String, Page)>,
    seek_drag: Option<f32>,

    // visuals
    art_key: Option<String>,
    /// The art of the song Automix is bringing in, for when it takes over.
    next_art: Option<(String, crate::art::Art)>,
    art_changed: f64,
    /// Artist page whose "Top songs" list is currently expanded (reset on navigation).
    pub artist_top_expanded: Option<String>,
    /// Cached artist pages keyed by channel id (instant revisit + "About the artist" card).
    artist_cache: std::collections::HashMap<String, ArtistPage>,
    /// Artist summary requests already in flight.
    artist_waiting: std::collections::HashSet<String>,
    /// Apple's page for each artist visited (their display name and hero clips).
    apple_artists: std::collections::HashMap<String, Option<crate::apple::Artwork>>,
    /// Motion sleeve master playlist per release key (`None`: Apple has none).
    apple_covers: std::collections::HashMap<String, Option<String>>,
    /// Releases Apple had nothing for when last asked, and when: asked again after a
    /// while, since a lookup can fail on a network hiccup rather than for good.
    apple_missed: std::collections::HashMap<String, std::time::Instant>,
    /// Decoders for the motion sleeves on screen.
    apple_motion: std::collections::HashMap<String, MotionView>,
    /// Apple lookups already in flight.
    apple_waiting: std::collections::HashSet<String>,
    /// Settings › Artist pages: the listener's own signature service, or empty.
    signature_api: String,
    /// Signatures already uploaded, by name key (`artist_signature::key`).
    signature_tex: std::collections::HashMap<String, egui::TextureHandle>,
    /// Signatures fetched but not yet uploaded, keyed the same way.
    signature_images: std::collections::HashMap<String, (usize, usize, Vec<u8>)>,
    /// Names the service had nothing for, and when: asked again after a minute.
    signature_missed: std::collections::HashMap<String, std::time::Instant>,
    /// Signature lookups already in flight.
    signature_waiting: std::collections::HashSet<String>,
    /// Settings › Playback: the listener's hi-res addon links, in the order given.
    hires_sources: Vec<String>,
    /// The "+ Add a source" row is open.
    hires_adding: bool,
    /// What's typed in that row, before it's added.
    hires_draft: String,
    /// Focus the draft row as soon as it opens.
    hires_focus: bool,
    /// Ask the addons for Dolby Atmos renditions.
    prefer_atmos: bool,
    /// What the playing stream is (codec, rate, depth, size), when a hi-res source
    /// supplied it, with the generation it belongs to.
    audio_info: Option<(u64, crate::hires::Info)>,
    accent: Color32,
    accent_curr: Color32,
    /// Selected theme preset (see `preset.rs`).
    theme_id: String,
    /// Preset whose chrome (glass, corner radius) is installed in the egui style.
    chrome_applied: Option<String>,
    /// Light or dark pages (the ytm-rs theme's; see `light_pages`).
    appearance: theme::Appearance,
    anim_bg: bool,
    reactive_bg: bool,
    pub(super) liquid_glass: bool,
    pub(super) cover_glow: bool,
    /// Skip the parts of music videos SponsorBlock marks as not music.
    sponsorblock: bool,
    /// Crossfade between songs, and over how many seconds.
    crossfade: bool,
    /// DJ-style handoff: the next song eases in under the last one (see `audio::Ramp`).
    automix: bool,
    /// Automix picks which song comes next, where the order is nobody's own.
    automix_order: bool,
    /// The song whose follower it is picking, and the last one it has for.
    ordering: Option<String>,
    ordered: Option<String>,
    crossfade_secs: u32,
    /// The equalizer: whether it's on, its bands (dB) and whether it keeps clear of clipping.
    eq_on: bool,
    eq_gains: crate::audio::eq::Gains,
    eq_no_clip: bool,
    /// The next song starts because this one is ending: crossfade into it.
    handoff: bool,
    /// The handoff just begun, for the play that starts the next song to pick up.
    pending_mix: Option<MixFrom>,
    /// The song an Automix handoff came from, shown until the next one is louder.
    mix_from: Option<MixFrom>,
    /// SponsorBlock segments for a video, and when one was last skipped.
    segments: Option<(String, Vec<crate::sponsorblock::Segment>)>,
    segment_skipped: f64,
    /// Background animation clock: advances only while music plays, so pausing
    /// freezes the motion instead of jumping when resumed.
    bg_time: f64,
    last_frame: f64,
    search_rect: Option<egui::Rect>,
    search_focused: bool,
    /// Give the search box its focus back (removing a past search takes it away).
    search_refocus: bool,
    /// A past search was removed during the current press: the rows below slide up
    /// under the held pointer, and must not go too.
    forget_held: bool,
    /// The past search being removed (its token) and when: it folds away first.
    forgetting: Option<(String, f64)>,
    /// Mouse-wheel distance still to be scrolled (smooth scrolling).
    wheel_pending: egui::Vec2,
    wheel_mods: egui::Modifiers,

    // now playing
    np_open: bool,
    np_tab: NpTab,
    queue_open: bool,
    pub details_open: bool,
    pub right_tab: RightTab,
    pub details_width: f32,
    pub queue_width: f32,
    pub spotify_matching: bool,
    pub spotify_play_gen: u64,
    pub sidebar_width: f32,
    pub followed_artists: HashSet<String>,
    pub spotify_two_way_sync: bool,
    pub spotify_sync_playlists: bool,
    pub spotify_sync_artists: bool,
    pub two_way_syncing: bool,
    pub spotify_auto_synced: bool,
    pub friend_activity: Vec<crate::transfer::spotify::FriendActivity>,
    pub friend_activity_loading: bool,
    pub friend_activity_error: Option<String>,
    pub friend_activity_last_fetch: Option<std::time::Instant>,
    pub devices_open: bool,
    pub remote_server: Option<crate::remote::RemoteServer>,
    pub remote_qr: Option<egui::TextureHandle>,
    pub connect: Arc<crate::connect::ConnectManager>,
    pub connect_manual_ip: String,
    connect_last_push: Option<std::time::Instant>,
    pub settings_search: String,
    /// The part of Settings that shows.
    pub settings_tab: pages::SettingsTab,
    pub devices_show_qr: bool,
    pub show_karaoke_button: bool,
    pub stations: Vec<crate::radio::Station>,
    /// Home's "Listen again" row, put together once per feed so playing doesn't reorder it.
    listen_again: Option<Vec<crate::model::Card>>,
    /// The page was just opened, so it starts at its top; going back returns to where it was.
    page_fresh: bool,
    /// The station the queue plays from.
    pub active_station: Option<String>,
    /// Songs asked for: the station, whether it starts with them (or carries on), and the
    /// number of the ask, so an answer to an older one is dropped.
    pub station_pending: Option<(String, bool, u64)>,
    station_asks: u64,
    /// The queue's songs a station picked, which it may pick anew (not ones added by hand).
    station_picked: HashSet<String>,
    pub station_rename: Option<(String, String)>,
    /// The station page's song search, while it's open.
    station_search: Option<station::Search>,
    pub pending_playlist_thumbs: Option<Vec<crate::model::Thumb>>,
    pub karaoke: f32,
    pub sleep_until: Option<f64>,
    pub sleep_after_track: bool,
    pub nerd_stats: bool,
    pub pick_seq: u64,
    fullscreen: bool,
    /// The mini player: the window shrunk to a strip.
    mini: mini::Mini,
    /// Every source's lyrics for the current song (by video ID).
    lyrics: Option<(String, LyricsSet)>,
    /// Romanization/translation for one source's lines: (video ID, source key, language, extras).
    lyrics_extras: Option<(String, String, String, crate::translate::Extras)>,
    /// The extras last asked for, so each is requested once.
    extras_asked: Option<(String, String, String)>,
    show_roman: bool,
    show_trans: bool,
    lyric_prefs: lyric_prefs::Prefs,
    lyric_view: karaoke::View,
    lyric_clock: lyric_prefs::Clock,
    /// Rotation of a "record" cover (radians); advances only while playing.
    record_angle: f64,

    // account / misc
    logged_in: bool,
    /// The Spotify transfer, running on the network runtime.
    transfer: Arc<crate::transfer::Transfer>,
    xfer: transfer::Setup,
    /// Listen together: the room we're in, if any.
    jam: jam::Session,
    signing_in: Arc<AtomicBool>,
    toast: Option<(String, f64)>,
    pub(super) debug_log: Vec<String>,

    // updates
    updater: Option<crate::update::Updater>,
    /// When the last automatic update check ran (app time, s).
    update_checked: Option<f64>,
    update_announced: bool,
    /// The version the "Update ready" card in the corner is about, until it is answered.
    update_card: Option<String>,
    /// Release notes dialog (update ready, or "See all notes").
    notes_dialog: Option<notes::NotesDialog>,
    /// Version whose "Updated to" card is showing, on the first launch after an update.
    whats_new: Option<String>,
    /// The user picked "Restart to update": install on exit, then relaunch.
    restart_for_update: bool,
    /// Settings › Network: the saved proxy setting (`proxy::active()` is this run's),
    /// the mode picked on the page, the custom address being typed, its error, and
    /// the last connection test (`Some(None)` while one runs).
    proxy_saved: crate::proxy::Setting,
    proxy_mode: crate::proxy::Setting,
    proxy_url: String,
    proxy_error: Option<String>,
    proxy_test: Arc<std::sync::Mutex<ProxyTest>>,
    /// Close and start again (the proxy changed).
    restart_app: bool,
    /// The media controls' cover as a local file (video id, `file://` path), fetched
    /// through the proxy: Windows would otherwise download the URL itself, directly.
    media_cover: Arc<std::sync::Mutex<Option<(String, String)>>>,

    // window
    /// Open BitChord automatically when Windows boots.
    pub(super) autostart: bool,
    /// Clicking × hides the window to the tray instead of quitting.
    close_to_tray: bool,
    /// Show the Downloads tab in the left sidebar.
    pub show_downloads: bool,
    /// The sidebar has the playlists above the stations.
    playlists_first: bool,
    /// Settings › Window: draw with wgpu (Vulkan) from the next start (renderer.rs).
    pub(super) wgpu_renderer: bool,
    /// The app icon (`appicon::ALL` id) shown on the window and in the tray.
    app_icon: &'static str,
    /// The tray icon, while the window is hidden.
    tray: Option<crate::tray::Tray>,
    /// Closing for real (Quit from the tray, restart to update): don't hide.
    exiting: bool,
    /// Minimized, or hidden in the tray: the window's geometry isn't worth saving.
    window_hidden: bool,
    /// eframe's saved window geometry ("window") from the last time it was visible.
    good_window: Option<String>,
    /// The sidebar is a narrow icon rail.
    sidebar_collapsed: bool,
    /// The sidebar playlists' order (by id), and the ones hidden from it.
    playlist_order: Vec<String>,
    hidden_playlists: HashSet<String>,
    pub spotify_excluded_playlists: HashSet<String>,
    pub playlist_decisions: std::collections::HashMap<String, String>,
    /// The collection page whose inline search is open, and what's typed in it.
    coll_search: Option<(String, String)>,
    actions: Vec<Action>,
    pub spotify_selected: Option<(crate::transfer::spotify::Entry, Option<crate::transfer::spotify::Playlist>, bool)>,
    pub spotify_entries: std::collections::HashMap<String, crate::transfer::spotify::Entry>,
    pub spotify_loaded_playlist: Arc<std::sync::Mutex<Option<(crate::transfer::spotify::Source, Result<crate::transfer::spotify::Playlist, String>)>>>,
    pub spotify_cache: Arc<std::sync::Mutex<std::collections::HashMap<String, Track>>>,
    pub bg_actions: Arc<std::sync::Mutex<Vec<Action>>>,
    pub blocked_tracks: std::collections::HashMap<String, crate::model::BlockedTrack>,
    pub playlist_mru: Vec<String>,
    pub list_sorts: sort::Sorts,
    pub blocked_artists: std::collections::HashMap<String, crate::model::BlockedArtist>,
    pub spotify_search: Option<(String, Vec<crate::transfer::spotify::Track>, Vec<crate::transfer::spotify::Entry>)>,
    pub playlist_recs: std::collections::HashMap<String, Vec<Track>>,
    pub playlist_recs_loading: std::collections::HashSet<String>,
    pub spotify_search_loading: bool,
    pub active_downloads: usize,
    dialog: Option<Dialog>,
    share_pending: Option<String>,
    smoke: Option<String>,
}

/// Longest crossfade offered, in seconds.
pub(super) const CROSSFADE_MAX: u32 = 12;

/// The song an Automix handoff came from. Its last stretch is still what you hear
/// while the next one eases in, so the player keeps showing it (with its art and
/// lyrics) until the next song is the louder of the two rather than switching at
/// the first beat of the blend.
pub(super) struct MixFrom {
    pub(super) track: Track,
    /// Its length and the handoff's length, in seconds.
    pub(super) total: f32,
    pub(super) mix: f32,
    /// How much of its end the seek bar marks: that stays where it was as the mix begins,
    /// though the blend itself may be shorter.
    pub(super) marked: f32,
    /// The audio thread has taken the handoff: the position reads the next song's again.
    pub(super) started: bool,
    /// The player has handed the screen to the next song. The mix keeps running after
    /// that, with this song's tail under it, so the "Mixing" caption stays until its end.
    pub(super) released: bool,
}

impl App {
    pub fn new(
        backend: Backend,
        audio: AudioHandle,
        ch: Channels,
        media: Option<Media>,
        bg: Option<Background>,
        water: Option<Water>,
        glass: Option<LiquidGlass>,
        storage: Option<&dyn eframe::Storage>,
    ) -> Self {
        let get = |k: &str| storage.and_then(|s| s.get_string(k));
        // Dev hook: YTM_FONT=<font name> tries a font without saving it.
        theme::set_font_choice(&dev_var("YTM_FONT").map(str::to_owned).or_else(|| get("font")).unwrap_or_default());
        // Background test runs don't show on the user's Discord, nor take over their shortcuts.
        let test_run = std::env::var_os("YTM_BACKGROUND").is_some();
        let discord_enabled = !test_run && get("discord_enabled").is_none_or(|v| v == "1");
        let app_icon = crate::appicon::load(backend.data_dir());
        let wgpu_renderer = crate::renderer::load(backend.data_dir()) == crate::renderer::Renderer::Wgpu;
        // Updates reinstall the shortcuts with the classic icon: always put ours back,
        // and keep the Start menu link pointing at this exe.
        if !test_run {
            crate::appicon::sync_shortcuts(app_icon, backend.data_dir());
        }
        crate::downloads::init(backend.data_dir(), &get("download_dir").unwrap_or_default());
        crate::lastfm::init(backend.data_dir());
        crate::listenbrainz::init(backend.data_dir());
        let logged_in = backend.is_logged_in();
        // Before any request: a song started at launch (dev hooks) must see this setting.
        backend.set_high_quality(get("high_quality").is_none_or(|v| v == "1"));
        // Before any request: a song started at launch must see the hi-res source too.
        let hires_source = get("hires_source").unwrap_or_default();
        let hires_sources: Vec<String> = hires_source.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned).collect();
        backend.set_hires_source(&hires_sources.join("\n"));
        let prefer_atmos = get("prefer_atmos").is_some_and(|v| v == "1");
        backend.set_prefer_atmos(prefer_atmos);
        backend.request(Req::Home(None));
        if logged_in {
            backend.request(Req::Library);
            backend.request(Req::Account);
            backend.warm_signed_in();
        }
        let transfer_handle = {
            let b = backend.clone();
            crate::transfer::Transfer::new(backend.data_dir(), Arc::new(move || b.wake()))
        };
        let anti_ai_filter = get("anti_ai_filter").is_none_or(|v| v == "1");
        backend.set_anti_ai(anti_ai_filter);
        let bg_actions: Arc<Mutex<Vec<Action>>> = Arc::new(Mutex::new(Vec::new()));
        let connect_mgr = {
            let bg = bg_actions.clone();
            let b = backend.clone();
            crate::connect::ConnectManager::start(backend.data_dir(), &backend, move |ev| {
                bg.lock().unwrap().push(Action::ConnectEvent(ev));
                b.wake();
            })
        };
        let stations = crate::radio::load_all(backend.data_dir());
        let mut app = Self {
            backend,
            audio,
            ch,
            media,
            discord: discord_enabled.then(crate::discord::Discord::spawn).flatten(),
            discord_enabled,
            discord_sent: None,
            lastfm_user: crate::lastfm::user(),
            lastfm_busy: Default::default(),
            lastfm_result: Default::default(),
            scrobble: None,
            listenbrainz_user: crate::listenbrainz::user(),
            listenbrainz_token_input: String::new(),
            listenbrainz_busy: Default::default(),
            listenbrainz_result: Default::default(),
            lb_scrobble: None,
            resume_at: None,
            resume_counts: false,
            listened_at: 0,
            queue_checked: None,
            was_focused: false,
            queue_source: get("queue_source").and_then(|s| {
                if let Some(id) = s.strip_prefix("playlist:") { Some(Target::Playlist(id.to_owned())) }
                else if let Some(id) = s.strip_prefix("album:") { Some(Target::Album(id.to_owned())) }
                else if let Some(id) = s.strip_prefix("artist:") { Some(Target::Artist(id.to_owned())) }
                else { None }
            }),
            play_pending: None,
            bg,
            glass,
            page: Page::Home,
            back: Vec::new(),
            forward: Vec::new(),
            page_changed: 0.0,
            loading: false,
            load_failed: false,
            search_text: String::new(),
            search_synced: String::new(),
            recent_searches: get("recent_searches").and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default(),
            search_pending: false,
            suggestions: Default::default(),
            suggest_cache: VecDeque::new(),
            suggest_sel: None,
            suggest_round: 0,
            forgets_pending: 0,
            suggest_due: None,
            search_due: None,
            home: None,
            listen_again: None,
            page_fresh: true,
            home_loading: true,
            home_retry_at: None,
            home_retries: 0,
            explore: None,
            search: None,
            lists: Lists::default(),
            artist: None,
            library: None,
            library_requested: std::time::Instant::now(),
            history: None,
            uploads: None,
            picked_uploads: Default::default(),
            liked: HashSet::new(),
            unliking: HashMap::new(),
            selection: Selection::default(),
            account_name: None,
            account_avatar: None,
            channels: None,
            channels_asked: None,
            switching_to: None,
            sidebar_cache: None,
            queue: Queue::new(match get("repeat").as_deref() {
                Some("all") => Repeat::All,
                Some("one") => Repeat::One,
                _ => Repeat::Off,
            }),
            generation: 0,
            buffering: false,
            skip_streak: 0,
            recoveries: 0,
            autoplay: get("autoplay").is_none_or(|v| v == "1"),
            anti_ai_filter,
            normalize: get("normalize").is_none_or(|v| v == "1"),
            log_volume: get("log_volume").is_none_or(|v| v == "1"),
            high_quality: get("high_quality").is_none_or(|v| v == "1"),
            play_songs: get("play_songs").is_none_or(|v| v == "1"),
            playing_as: None,
            output_device: get("output_device").filter(|d| !d.is_empty()).map(|id| (id, get("output_device_name").unwrap_or_default())),
            output_devices: Vec::new(),
            updater: None,
            autostart: crate::autostart::is_enabled(),
            close_to_tray: get("close_to_tray").is_some_and(|v| v == "1"),
            show_downloads: get("show_downloads").is_none_or(|v| v == "1"),
            playlists_first: get("playlists_first").is_some_and(|v| v == "1"),
            wgpu_renderer,
            app_icon,
            tray: None,
            exiting: false,
            window_hidden: false,
            good_window: get("window"),
            sidebar_collapsed: get("sidebar_collapsed").is_some_and(|v| v == "1"),
            playlist_order: get("playlist_order").map(|v| v.lines().filter(|l| !l.is_empty()).map(str::to_owned).collect()).unwrap_or_default(),
            hidden_playlists: get("hidden_playlists").map(|v| v.lines().filter(|l| !l.is_empty()).map(str::to_owned).collect()).unwrap_or_default(),
            spotify_excluded_playlists: get("spotify_excluded_playlists").map(|v| v.lines().filter(|l| !l.is_empty()).map(str::to_owned).collect()).unwrap_or_default(),
            playlist_decisions: get("playlist_decisions").and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default(),
            coll_search: None,
            update_checked: None,
            update_announced: false,
            update_card: None,
            notes_dialog: None,
            // First launch of a newer version than last time: show what changed.
            // YTM_WHATS_NEW=1 shows the card for this version regardless.
            whats_new: {
                let current = crate::update::current_version();
                let last = get("last_version");
                (std::env::var_os("YTM_WHATS_NEW").is_some() || last.is_some_and(|v| crate::update::newer(&current, &v))).then_some(current)
            },
            restart_for_update: false,
            proxy_saved: crate::proxy::active().clone(),
            proxy_mode: crate::proxy::active().clone(),
            proxy_url: match crate::proxy::active() {
                crate::proxy::Setting::Custom(u) => u.clone(),
                _ => String::new(),
            },
            proxy_error: None,
            proxy_test: Default::default(),
            restart_app: false,
            media_cover: Default::default(),
            radio_pending: false,
            album_pending: None,
            seek_drag: None,
            art_key: None,
            next_art: None,
            water,
            station_bg: crate::water::Style::from_key(&dev_var("YTM_STATION_BG").map(str::to_owned).or_else(|| get("station_bg")).unwrap_or_default()),
            record_at: egui::Pos2::ZERO,
            artist_top_expanded: None,
            artist_cache: Default::default(),
            artist_waiting: Default::default(),
            apple_artists: Default::default(),
            apple_covers: Default::default(),
            apple_missed: Default::default(),
            apple_motion: Default::default(),
            apple_waiting: Default::default(),
            signature_api: get("signature_api").unwrap_or_default(),
            signature_tex: Default::default(),
            signature_images: Default::default(),
            signature_missed: Default::default(),
            signature_waiting: Default::default(),
            hires_sources,
            hires_adding: false,
            hires_draft: String::new(),
            hires_focus: false,
            prefer_atmos,
            audio_info: None,
            art_changed: -10.0,
            accent: theme::RED,
            accent_curr: theme::RED,
            theme_id: crate::preset::DEFAULT_ID.to_owned(),
            chrome_applied: None,
            // Dev hook: YTM_APPEARANCE=light|dark|system tries a mode without saving it.
            appearance: theme::Appearance::from_key(&dev_var("YTM_APPEARANCE").map(str::to_owned).or_else(|| get("appearance")).unwrap_or_default()),
            anim_bg: get("anim_bg").is_none_or(|v| v == "1"),
            reactive_bg: get("reactive_bg").is_none_or(|v| v == "1"),
            liquid_glass: get("liquid_glass_opt").is_some_and(|v| v == "1"),
            cover_glow: get("cover_glow").is_some_and(|v| v == "1"),
            sponsorblock: get("sponsorblock").is_some_and(|v| v == "1"),
            crossfade: get("crossfade").is_some_and(|v| v == "1"),
            automix: get("automix").is_some_and(|v| v == "1"),
            automix_order: get("automix_order").is_none_or(|v| v == "1"),
            ordering: None,
            ordered: None,
            handoff: false,
            pending_mix: None,
            mix_from: None,
            crossfade_secs: get("crossfade_secs").and_then(|v| v.parse().ok()).unwrap_or(5).clamp(1, CROSSFADE_MAX),
            eq_on: get("eq").is_some_and(|v| v == "1"),
            eq_gains: get("eq_gains").and_then(|v| parse_gains(&v)).unwrap_or_default(),
            eq_no_clip: get("eq_no_clip").is_none_or(|v| v == "1"),
            segments: None,
            segment_skipped: f64::NEG_INFINITY,
            bg_time: 0.0,
            last_frame: 0.0,
            search_rect: None,
            search_focused: false,
            search_refocus: false,
            forget_held: false,
            forgetting: None,
            wheel_pending: egui::Vec2::ZERO,
            wheel_mods: egui::Modifiers::NONE,
            np_open: false,
            np_tab: if get("np_art").is_some_and(|v| v == "1") { NpTab::Art } else { NpTab::Lyrics },
            queue_open: false,
            details_open: false,
            right_tab: RightTab::Details,
            details_width: 270.0,
            queue_width: 300.0,
            spotify_matching: false,
            spotify_play_gen: 0,
            sidebar_width: 250.0,
            followed_artists: Default::default(),
            spotify_two_way_sync: get("spotify_two_way_sync").is_some_and(|v| v == "1"),
            spotify_sync_playlists: get("spotify_sync_playlists").is_none_or(|v| v == "1"),
            spotify_sync_artists: get("spotify_sync_artists").is_some_and(|v| v == "1"),
            two_way_syncing: false,
            spotify_auto_synced: false,
            friend_activity: Vec::new(),
            friend_activity_loading: false,
            friend_activity_error: None,
            friend_activity_last_fetch: None,
            devices_open: false,
            remote_server: Some(crate::remote::RemoteServer::new()),
            remote_qr: None,
            connect: connect_mgr,
            connect_manual_ip: String::new(),
            connect_last_push: None,
            settings_search: String::new(),
            settings_tab: Default::default(),
            devices_show_qr: false,
            show_karaoke_button: get("show_karaoke_button").is_some_and(|v| v == "1"),
            stations,
            active_station: None,
            station_pending: None,
            station_asks: 0,
            station_picked: HashSet::new(),
            station_rename: None,
            station_search: None,
            pending_playlist_thumbs: None,
            karaoke: 0.0,
            sleep_until: None,
            sleep_after_track: false,
            nerd_stats: get("nerd_stats").is_some_and(|v| v == "1"),
            pick_seq: 0,
            fullscreen: false,
            mini: mini::Mini::load(get),
            lyrics: None,
            lyrics_extras: None,
            extras_asked: None,
            show_roman: get("show_roman").is_none_or(|v| v == "1"),
            show_trans: get("show_trans").is_none_or(|v| v == "1"),
            lyric_prefs: lyric_prefs::Prefs::load(&get),
            lyric_view: Default::default(),
            lyric_clock: Default::default(),
            record_angle: 0.0,
            logged_in,
            signing_in: Default::default(),
            transfer: transfer_handle,
            xfer: Default::default(),
            jam: Default::default(),
            toast: None,
            debug_log: Vec::new(),
            actions: Vec::new(),
            spotify_selected: None,
            spotify_entries: Default::default(),
            spotify_loaded_playlist: Arc::new(Mutex::new(None)),
            spotify_cache: Arc::new(Mutex::new(std::collections::HashMap::new())),
            bg_actions,
            blocked_tracks: get("blocked_tracks").and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default(),
            playlist_mru: get("playlist_mru").and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default(),
            list_sorts: get("list_sorts").and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default(),
            blocked_artists: get("blocked_artists").and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default(),
            spotify_search: None,
            playlist_recs: Default::default(),
            playlist_recs_loading: Default::default(),
            spotify_search_loading: false,
            active_downloads: 0,
            dialog: None,
            share_pending: None,
            smoke: None,
        };
        app.request_liked(false);
        // Dev hooks: YTM_SMOKE="query" searches and plays the first song ("id:<videoId>[,<videoId>…]"
        // plays that video); YTM_SEARCH
        // only searches; YTM_PAGE opens a page; YTM_NOWPLAYING opens the overlay.
        if let Some(s) = get(SESSION_KEY).filter(|_| std::env::var_os("YTM_SMOKE").is_none()) {
            app.restore_session(&s);
        }
        let smoke = std::env::var("YTM_SMOKE").ok().filter(|q| !q.is_empty());
        if let Some(ids) = smoke.as_deref().and_then(|q| q.strip_prefix("id:")) {
            // "id:a,b,c" queues several.
            let track = |id: &str| Track { id: id.to_owned(), title: id.to_owned(), artists: vec![], album: None, duration: None, thumbs: vec![], track_nr: None, plays: None, music_video: false };
            app.play_list(ids.split(',').map(track).collect(), 0);
        } else if let Some(q) = smoke {
            app.go(Page::Search(q.clone()));
            app.smoke = Some(q);
        } else if let Some(q) = std::env::var("YTM_SEARCH").ok().filter(|q| !q.is_empty()) {
            app.go(Page::Search(q));
        }
        match std::env::var("YTM_PAGE").as_deref() {
            Ok("home") => app.go(Page::Home),
            Ok("new") | Ok("explore") => app.go(Page::New),
            Ok("library") => app.go(Page::Library(LibTab::Playlists)),
            Ok("uploads") => app.go(Page::Library(LibTab::Uploads)),
            Ok("liked") => app.go(Page::Library(LibTab::Songs)),
            Ok("history") => app.go(Page::Library(LibTab::History)),
            Ok("settings") => app.go(Page::Settings),
            // "settings:Sound" opens that part of it.
            Ok(p) if p.starts_with("settings:") => {
                app.settings_tab = pages::SettingsTab::named(&p[9..]).unwrap_or_default();
                app.go(Page::Settings);
            }
            Ok("transfer") => app.go(Page::Transfer),
            Ok("jam") => app.go(Page::Jam),
            Ok(p) if p.starts_with("radio:") => app.go(Page::Radio(p.to_owned())),
            Ok(p) if p.starts_with("album:") => app.go(Page::Album(p[6..].to_owned())),
            Ok(p) if p.starts_with("artist:") => app.go(Page::Artist(p[7..].to_owned())),
            Ok(p) if p.starts_with("playlist:") => app.go(Page::Playlist(p[9..].to_owned())),
            _ => {}
        }
        // YTM_STATION=<id> starts a saved station.
        if let Ok(id) = std::env::var("YTM_STATION") {
            app.request_station(&id, true);
        }
        // YTM_UPLOAD=<file> uploads that file as if it had been picked.
        if let Some(f) = std::env::var_os("YTM_UPLOAD") {
            *app.picked_uploads.lock().unwrap() = Some(vec![f.into()]);
        }
        // Dev hook: YTM_PROXY_INPUT=<address> opens Settings › System on Custom with it typed in.
        if let Some(v) = dev_var("YTM_PROXY_INPUT") {
            app.proxy_mode = crate::proxy::Setting::Custom(String::new());
            app.proxy_url = v.to_owned();
            app.settings_tab = pages::SettingsTab::System;
        }
        if std::env::var("YTM_NOWPLAYING").is_ok() {
            app.np_open = true;
        }
        app.jam.name = get("jam_name").unwrap_or_default();
        // Last launch's name, picture and playlists, so they show at once; the account
        // menu and the library replace them when they arrive.
        if app.logged_in
            && let Some(c) = get("account_cache").and_then(|j| serde_json::from_str::<AccountCache>(&j).ok())
        {
            app.account_name = c.name;
            app.account_avatar = c.avatar;
            app.sidebar_cache = Some(c.playlists).filter(|p| !p.is_empty());
        }
        // Dev hook: YTM_DETAILS=<px> opens the now playing panel that wide.
        if let Some(w) = std::env::var("YTM_DETAILS").ok().and_then(|w| w.parse().ok()) {
            app.details_open = true;
            app.details_width = w;
        }
        // Dev hook: YTM_QUEUE opens the queue drawer.
        if std::env::var_os("YTM_QUEUE").is_some() {
            app.queue_open = true;
        }
        jam::dev_hooks(&mut app);
        app.audio.set_normalize(app.normalize);
        app.set_crossfade();
        app.set_eq();
        app.transfer.ensure_account(&app.backend);
        app
    }

    pub fn refresh_friend_activity(&mut self, force_fresh: bool) {
        if self.friend_activity_loading {
            return;
        }
        let is_signed_in = matches!(*self.transfer.account.lock().unwrap(), crate::transfer::Account::SignedIn { .. });
        if !is_signed_in {
            return;
        }
        self.friend_activity_loading = true;
        self.friend_activity_error = None;
        self.friend_activity_last_fetch = Some(std::time::Instant::now());

        let xfer = self.transfer.clone();
        let b = self.backend.clone();
        let bg_actions = self.bg_actions.clone();

        self.backend.spawn(async move {
            let res = xfer.fetch_friend_activity(force_fresh).await;
            bg_actions.lock().unwrap().push(Action::FriendActivityLoaded(res));
            b.wake();
        });
    }

    // ---------------------------------------------------------------- navigation

    fn ensure_spotify_playlist_loaded(&mut self) {
        if let Page::SpotifyPlaylist(id) = &self.page {
            let needs_load = self.spotify_selected.as_ref().is_none_or(|(e, _, _)| e.source.id() != id);
            if needs_load && let Some(entry) = self.spotify_entries.get(id).cloned() {
                self.spotify_selected = Some((entry.clone(), None, true));
                let xfer = self.transfer.clone();
                let b = self.backend.clone();
                let slot = self.spotify_loaded_playlist.clone();
                let src = entry.source.clone();
                xfer.fetch_spotify_playlist(&b, src.clone(), move |res| {
                    *slot.lock().unwrap() = Some((src, res));
                });
            }
        }
    }

    fn go(&mut self, page: Page) {
        self.np_open = false;
        if page == self.page {
            // Clicking the page you're on refreshes it.
            self.refresh();
            return;
        }
        // Leaving a page deloads its motion clips: no decoder keeps running unseen.
        self.apple_motion.clear();
        self.page_fresh = true;
        let prev = std::mem::replace(&mut self.page, page);
        self.back.retain(|p| *p != prev);
        self.back.push(prev);
        if self.back.len() > 30 {
            self.back.remove(0);
        }
        self.forward.clear();
        self.ensure_spotify_playlist_loaded();
        self.page_loaded();
    }

    fn nav_back(&mut self) {
        if self.np_open {
            self.np_open = false;
        } else if let Some(p) = self.back.pop() {
            self.apple_motion.clear();
            self.forward.push(std::mem::replace(&mut self.page, p));
            self.ensure_spotify_playlist_loaded();
            self.page_loaded();
        }
    }

    fn nav_forward(&mut self) {
        if let Some(p) = self.forward.pop() {
            self.apple_motion.clear();
            self.back.push(std::mem::replace(&mut self.page, p));
            self.ensure_spotify_playlist_loaded();
            self.page_loaded();
        }
    }

    /// Reload the current page's data in place: no page transition, the page stays as
    /// it is until the new data arrives.
    pub(crate) fn spotify_playlist_art(&self, title: &str) -> Option<crate::model::Thumb> {
        let trimmed = title.trim();
        let needle = trimmed
            .strip_suffix(" from Spotify")
            .or_else(|| trimmed.strip_suffix(" from spotify"))
            .unwrap_or(trimmed)
            .trim();
        if needle.is_empty() {
            return None;
        }
        let guard = self.transfer.account.lock().ok()?;
        let crate::transfer::Account::SignedIn { library, .. } = &*guard else {
            return None;
        };
        let url = library
            .iter()
            .find(|e| e.name.trim().eq_ignore_ascii_case(needle))
            .and_then(|e| e.art.as_ref())?;
        Some(crate::model::Thumb { url: url.clone(), width: 544, height: 544 })
    }

    fn spotify_playlist_art_map(&self) -> Option<Arc<std::collections::HashMap<String, crate::model::Thumb>>> {
        let guard = self.transfer.account.try_lock().ok()?;
        let crate::transfer::Account::SignedIn { library, .. } = &*guard else {
            return Some(Arc::new(std::collections::HashMap::new()));
        };
        let mut map = std::collections::HashMap::with_capacity(library.len());
        for e in library {
            if let Some(url) = e.art.as_ref() {
                let trimmed = e.name.trim();
                let needle = trimmed
                    .strip_suffix(" from Spotify")
                    .or_else(|| trimmed.strip_suffix(" from spotify"))
                    .unwrap_or(trimmed)
                    .trim()
                    .to_ascii_lowercase();
                if !needle.is_empty() {
                    map.entry(needle).or_insert_with(|| crate::model::Thumb {
                        url: url.clone(),
                        width: 544,
                        height: 544,
                    });
                }
            }
        }
        Some(Arc::new(map))
    }

    fn refresh(&mut self) {
        let changed = self.page_changed;
        self.page_loaded();
        self.page_changed = changed;
    }

    /// Start the page transition and (re)load the page's data. Every page refreshes on
    /// each visit (things change outside the app: likes, other devices, new releases),
    /// showing the cached copy meanwhile.
    fn page_loaded(&mut self) {
        self.page_changed = -1.0; // stamped with the frame time on the next pass
        self.artist_top_expanded = None;
        // The search box holds the query of the search page you're on, and is empty elsewhere.
        self.search_synced = match &self.page {
            Page::Search(q) => q.clone(),
            _ => String::new(),
        };
        self.search_text = self.search_synced.clone();
        self.suggestions = Default::default();
        self.suggest_sel = None;
        self.search_due = None;
        // Choosing a transfer match lasts while searching; any other page ends it.
        if !matches!(self.page, Page::Search(_)) {
            self.xfer.picking = None;
        }
        if let Some(id) = self.page_list().map(str::to_owned) {
            self.lists.move_to_front(&id);
        }
        let req = match &self.page.clone() {
            Page::Home if !self.home_loading && self.home.as_ref().is_none_or(|h| h.shelves.is_empty()) => {
                self.home_loading = true;
                self.home_retries = 0;
                self.home_retry_at = None;
                Some(Req::Home(None))
            }
            Page::New => Some(Req::Explore(self.preferred_artist_ids())),
            // The empty search is the page's landing state: nothing to ask for.
            Page::Search(q) if !q.trim().is_empty() && self.search.as_ref().is_none_or(|s| &s.query != q) => {
                self.trigger_spotify_search(q);
                Some(Req::Search(q.clone()))
            }
            Page::Album(id) | Page::Playlist(id) => {
                self.visit_list(id, matches!(self.page, Page::Album(_)));
                None
            }
            Page::Artist(id) => {
                if let Some(cached) = self.artist_cache.get(id) {
                    self.artist = Some(cached.clone());
                }
                Some(Req::Artist(id.clone()))
            }
            Page::Library(LibTab::History) if self.logged_in => Some(Req::History),
            Page::Library(LibTab::Uploads) if self.logged_in => Some(Req::Uploads),
            Page::Library(LibTab::Songs) => {
                if self.logged_in {
                    self.visit_list(LIKED_MUSIC, false);
                    if self.spotify_two_way_sync && !self.two_way_syncing && self.transfer.cookie().is_some() {
                        self.actions.push(Action::StartTwoWayLikedSync(false));
                    }
                }
                None
            }
            Page::Library(LibTab::Spotify) => None,
            Page::Library(_) if self.logged_in => Some(Req::Library),
            _ => None,
        };
        // The spinner is only for a page with nothing to show yet.
        let cached = match &self.page {
            Page::Home => self.home.is_some(),
            Page::New => self.explore.is_some(),
            Page::Album(id) | Page::Playlist(id) => self.opened(id).is_some(),
            Page::Artist(id) => self.artist.as_ref().is_some_and(|a| &a.id == id) || self.artist_cache.contains_key(id),
            Page::Library(LibTab::History) => self.history.is_some(),
            Page::Library(LibTab::Uploads) => self.uploads.is_some(),
            Page::Library(LibTab::Songs) => self.opened(LIKED_MUSIC).is_some(),
            Page::Library(LibTab::Spotify) | Page::SpotifyPlaylist(_) | Page::Radio(_) => true,
            Page::Library(_) => self.library.is_some(),
            _ => false,
        };
        let coming = self.page_list().is_some_and(|id| self.lists.loading(id));
        self.loading = (req.is_some() || coming) && !cached;
        self.load_failed = false;
        match req {
            Some(Req::Library) => self.request_library(),
            Some(r) => self.backend.request(r),
            None => {}
        }
    }

    /// The album or playlist the page shows (the Library's liked songs are Liked Music).
    fn page_list(&self) -> Option<&str> {
        match &self.page {
            Page::Album(id) | Page::Playlist(id) => Some(id),
            Page::Library(LibTab::Songs) => Some(LIKED_MUSIC),
            _ => None,
        }
    }

    /// Ask Apple, once, for the release's motion sleeve.
    fn apple_cover(&mut self, album: &str, artist: &str, title: Option<&str>) {
        if !MOTION_COVERS || album.is_empty() || artist.is_empty() {
            return;
        }
        let key = format!("{album}\u{1}{artist}");
        if self.apple_covers.contains_key(&key) {
            return;
        }
        if self.apple_missed.get(&key).is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(300)) {
            return;
        }
        if !self.apple_waiting.insert(key.clone()) {
            return;
        }
        self.backend.request(Req::AppleCover {
            key,
            album: album.to_owned(),
            artist: artist.to_owned(),
            title: title.map(str::to_owned),
        });
    }

    /// The newest frame of the release's motion sleeve, started the first time it's seen.
    /// `None` until Apple has answered (or if it has no clip for the release).
    fn apple_sprite(&mut self, ctx: &egui::Context, album: &str, artist: &str, max_width: u32) -> Option<widgets::MotionSprite> {
        if !MOTION_COVERS {
            return None;
        }
        let key = format!("{album}\u{1}{artist}");
        let url = self.apple_covers.get(&key)?.clone()?;
        self.motion_sprite(ctx, key, &url, max_width)
    }

    /// The artist's handwritten signature, from the service in Settings: asked for once
    /// per name, uploaded the frame it arrives. `None` while it's on its way or when
    /// the service has none for them.
    fn signature_texture(&mut self, ctx: &egui::Context, name: &str) -> Option<egui::TextureHandle> {
        let endpoint = crate::artist_signature::endpoint(&self.signature_api);
        let canon = crate::artist_signature::key(name);
        if endpoint.is_empty() || canon.is_empty() {
            return None;
        }
        // The link is part of the key: an answer from a service the field no longer
        // holds is not this artist's signature.
        let key = format!("{endpoint}\u{1}{canon}");
        if let Some(tex) = self.signature_tex.get(&key) {
            return Some(tex.clone());
        }
        if let Some((w, h, rgba)) = self.signature_images.remove(&key) {
            let image = egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba);
            let tex = ctx.load_texture("artist-signature", image, egui::TextureOptions::LINEAR);
            // A few artists' marks at most: the header never shows two at once.
            if self.signature_tex.len() >= 8 {
                self.signature_tex.clear();
            }
            self.signature_tex.insert(key, tex.clone());
            return Some(tex);
        }
        if self.signature_missed.get(&key).is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(60)) {
            return None;
        }
        if self.signature_waiting.insert(key.clone()) {
            self.backend.request(Req::ArtistSignature { key, endpoint, name: name.to_owned() });
        }
        None
    }

    /// A new link is a different service: what was read from the old one is no longer
    /// evidence.
    pub(super) fn signature_reset(&mut self) {
        self.signature_tex.clear();
        self.signature_images.clear();
        self.signature_missed.clear();
        self.signature_waiting.clear();
    }

    /// The newest frame of a motion clip, started the first time it's seen. The decoders
    /// on screen are capped so old pages don't leave threads behind.
    fn motion_sprite(&mut self, ctx: &egui::Context, key: String, url: &str, max_width: u32) -> Option<widgets::MotionSprite> {
        // One decoder per release. The strip and the player ask for different sizes, and
        // replacing it per caller would restart the clip every frame and never show a
        // frame: a bigger view takes over only when it needs a wider decode.
        let stale = self.apple_motion.get(&key).map_or(true, |v| v.width < max_width);
        if stale {
            if self.apple_motion.len() >= 8 {
                self.apple_motion.clear();
            }
            self.apple_motion.insert(key.clone(), MotionView::new(crate::motion::play(ctx, url, max_width), max_width));
        }
        let tex = self.apple_motion.get_mut(&key)?.texture(ctx)?;
        Some(widgets::MotionSprite { id: tex.id(), size: tex.size_vec2() })
    }

    fn target_accent(&self) -> Color32 {
        // If current song has sampled album art accent, use it for dynamic cover tinting!
        if self.accent != theme::RED {
            let c = self.accent;
            let luma = 0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32;
            // Dark ones are lifted until they read on a dark page, in the hue the cover has.
            return if luma < 120.0 { theme::lerp_color(c, Color32::WHITE, (120.0 - luma) / (255.0 - luma)) } else { c };
        }

        // Default: match mobile app (Spotify Green #1ED760 on Library/Spotify, else mobile signature #FA2D48)
        if matches!(self.page, Page::Library(_)) || self.spotify_selected.is_some() {
            Color32::from_rgb(30, 215, 96) // #1ED760 Vibrant Spotify Green
        } else {
            theme::RED // #FA2D48 BitChord Mobile Signature Coral Red
        }
    }

    fn accent_color(&self) -> Color32 {
        let c = self.accent_curr;
        // A pale cover's accent would vanish on a light page.
        let luma = 0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32;
        if theme::light() && luma > 115.0 { theme::lerp_color(Color32::BLACK, c, 115.0 / luma) } else { c }
    }

    /// Whether pages draw light: only the ytm-rs theme has a light mode, and it follows
    /// Settings › Appearance › Mode.
    fn light_pages(&self, ctx: &egui::Context) -> bool {
        self.look().id == crate::preset::DEFAULT_ID && self.appearance.is_light(ctx)
    }

    /// The active theme preset. Synced once per frame (`sync_look`), so this is a plain
    /// index, not a search.
    fn look(&self) -> &'static crate::preset::Preset {
        crate::preset::active()
    }

    fn sync_look(&self) {
        let id = self.theme_id.as_str();
        if crate::preset::active().id != id {
            crate::preset::set_active(id);
        }
    }

    /// Height of the full-width bottom player bar.
    fn bar_height(&self) -> f32 {
        82.0
    }

    fn toast(&mut self, msg: impl Into<String>) {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        let t0 = START.get_or_init(std::time::Instant::now);
        let msg = msg.into();
        let entry = format!("[{:.1}s] {msg}", t0.elapsed().as_secs_f32());
        if msg.contains("failed") || msg.contains("Error") || msg.contains("http") || msg.contains("Can't play") || msg.contains("Skipped") {
            log::warn!("ui: toast: {msg}");
        } else {
            log::info!("ui: toast: {msg}");
        }
        self.debug_log.push(entry);
        if self.debug_log.len() > 100 {
            let drain = self.debug_log.len() - 100;
            self.debug_log.drain(..drain);
        }
        self.toast = Some((msg, -1.0));
    }

    pub(super) fn bump_playlist_mru(&mut self, id: &str) {
        self.playlist_mru.retain(|p| p != id);
        self.playlist_mru.insert(0, id.to_owned());
        self.playlist_mru.truncate(64);
    }

    /// Trigger asynchronous search on Spotify catalogue (works both signed-in and anonymously).
    pub fn trigger_spotify_search(&mut self, query: &str) {
        let q = query.trim().to_owned();
        if q.is_empty() {
            return;
        }
        self.spotify_search_loading = true;
        let xfer = self.transfer.clone();
        let bg_actions = self.bg_actions.clone();
        let b = self.backend.clone();
        self.backend.spawn(async move {
            match xfer.search_spotify(&q).await {
                Ok((tracks, playlists)) => {
                    bg_actions.lock().unwrap().push(Action::SpotifySearchResults { query: q, tracks, playlists });
                }
                Err(e) => {
                    log::debug!("spotify search failed for '{q}': {e:#}");
                    bg_actions.lock().unwrap().push(Action::SpotifySearchResults {
                        query: q,
                        tracks: Vec::new(),
                        playlists: Vec::new(),
                    });
                }
            }
            b.wake();
        });
    }

    pub fn set_playlist_decision(&mut self, key: &str, decision: &str) {
        self.playlist_decisions.insert(key.to_string(), decision.to_string());
    }

    pub fn clear_playlist_decisions(&mut self) {
        self.playlist_decisions.clear();
    }

    /// The name and target of the currently playing context (Playlist, Album, or Liked Music),
    /// matching Spotify desktop header behavior.
    pub fn playing_context(&self) -> Option<(String, Option<Target>)> {
        if let Some((entry, _, _)) = &self.spotify_selected {
            return Some((entry.name.clone(), None));
        }

        let curr_track = self.shown().or_else(|| self.current());

        match &self.queue_source {
            Some(Target::Playlist(id)) if id == LIKED_MUSIC => {
                Some(("Liked Music".to_string(), Some(Target::Playlist(id.clone()))))
            }
            Some(Target::Playlist(id)) => {
                if let Some(o) = self.opened(id) {
                    Some((o.c.title.clone(), Some(Target::Playlist(id.clone()))))
                } else if let Some(lib) = &self.library {
                    if let Some(c) = lib.playlists.iter().find(|c| c.target == Target::Playlist(id.clone())) {
                        Some((c.title.clone(), Some(Target::Playlist(id.clone()))))
                    } else {
                        Some(("Playlist".to_string(), Some(Target::Playlist(id.clone()))))
                    }
                } else {
                    Some(("Playlist".to_string(), Some(Target::Playlist(id.clone()))))
                }
            }
            Some(Target::Album(id)) => {
                if let Some(o) = self.opened(id) {
                    Some((o.c.title.clone(), Some(Target::Album(id.clone()))))
                } else if let Some(lib) = &self.library {
                    if let Some(c) = lib.albums.iter().find(|c| c.target == Target::Album(id.clone())) {
                        Some((c.title.clone(), Some(Target::Album(id.clone()))))
                    } else if let Some(t) = curr_track && let Some(a) = &t.album {
                        Some((a.name.clone(), Some(Target::Album(id.clone()))))
                    } else {
                        Some(("Album".to_string(), Some(Target::Album(id.clone()))))
                    }
                } else if let Some(t) = curr_track && let Some(a) = &t.album {
                    Some((a.name.clone(), Some(Target::Album(id.clone()))))
                } else {
                    Some(("Album".to_string(), Some(Target::Album(id.clone()))))
                }
            }
            Some(Target::Artist(id)) => {
                if let Some(o) = self.opened(id) {
                    Some((o.c.title.clone(), Some(Target::Artist(id.clone()))))
                } else if let Some(t) = curr_track {
                    Some((t.artist_line(), Some(Target::Artist(id.clone()))))
                } else {
                    Some(("Artist".to_string(), Some(Target::Artist(id.clone()))))
                }
            }
            None => {
                if let Some(t) = curr_track && let Some(a) = &t.album && !a.name.is_empty() {
                    let target = a.id.as_ref().map(|id| Target::Album(id.clone()));
                    Some((a.name.clone(), target))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Whether a track or its artist is in the local blocklist.
    pub fn is_track_blocked(&self, t: &Track) -> bool {
        if self.blocked_tracks.contains_key(&t.id) {
            return true;
        }
        for a in &t.artists {
            if let Some(id) = &a.id {
                if self.blocked_artists.contains_key(id) {
                    return true;
                }
            }
            if self.blocked_artists.contains_key(&a.name) {
                return true;
            }
        }
        false
    }

    /// Permanently block a track: sends dislike to YouTube Music and skips if currently playing.
    pub fn block_track(&mut self, t: Track) {
        if self.logged_in {
            self.backend.request(crate::backend::Req::Dislike(t.id.clone()));
        }
        let title = t.title.clone();
        let blocked = crate::model::BlockedTrack {
            id: t.id.clone(),
            title: t.title.clone(),
            artist: t.artist_line(),
            thumb: t.thumbs.first().map(|th| th.url.clone()),
        };
        self.blocked_tracks.insert(t.id.clone(), blocked);
        self.toast(format!("Blocked \"{}\"", title));
        if self.current_id() == Some(&t.id) {
            self.next();
        }
    }

    /// Unblock a previously blocked track.
    pub fn unblock_track(&mut self, id: &str) {
        if let Some(t) = self.blocked_tracks.remove(id) {
            self.toast(format!("Unblocked \"{}\"", t.title));
        }
    }

    /// Permanently block an artist: skips current track if it matches.
    pub fn block_artist(&mut self, id: String, name: String) {
        self.blocked_artists.insert(id.clone(), crate::model::BlockedArtist { id, name: name.clone() });
        self.toast(format!("Blocked artist \"{}\"", name));
        if let Some(curr) = self.current() {
            if self.is_track_blocked(curr) {
                self.next();
            }
        }
    }

    /// Unblock a previously blocked artist.
    pub fn unblock_artist(&mut self, id: &str) {
        if let Some(a) = self.blocked_artists.remove(id) {
            self.toast(format!("Unblocked artist \"{}\"", a.name));
        }
    }

    pub fn sync_remote(&mut self) {
        let cmds = self.remote_server.as_ref().map(|s| s.poll_commands()).unwrap_or_default();
        for cmd in cmds {
            match cmd {
                crate::remote::RemoteCommand::Play => {
                    if !self.playing() { self.toggle(); }
                }
                crate::remote::RemoteCommand::Pause => {
                    if self.playing() { self.toggle(); }
                }
                crate::remote::RemoteCommand::Toggle => {
                    self.toggle();
                }
                crate::remote::RemoteCommand::Next => {
                    self.next();
                }
                crate::remote::RemoteCommand::Prev => {
                    self.prev();
                }
                crate::remote::RemoteCommand::Seek(pos) => {
                    self.actions.push(Action::Seek(pos));
                }
                crate::remote::RemoteCommand::Volume(vol) => {
                    self.audio.set_volume(vol.clamp(0.0, 1.0));
                }
                crate::remote::RemoteCommand::Shuffle => {
                    self.toggle_shuffle();
                }
                crate::remote::RemoteCommand::Repeat => {
                    self.queue.repeat = if self.queue.repeat == Repeat::Off { Repeat::All } else { Repeat::Off };
                }
            }
        }

        if let Some(srv) = self.remote_server.as_ref() {
            let track = self.shown().cloned().or_else(|| self.current().cloned());
            let status = &self.audio.status;
            let (total, pos) = if let Some(h) = self.mix_hold() {
                (h.total, self.mix_hold_pos(h))
            } else {
                let total = status.duration().map(|d| d.as_secs_f32())
                    .or(track.as_ref().and_then(|t| t.duration).map(|d| d as f32))
                    .unwrap_or(0.0);
                let pos = status.position_smooth().as_secs_f32();
                (total, pos)
            };
            let repeat_str = match self.queue.repeat {
                Repeat::Off => "off",
                Repeat::All => "all",
                Repeat::One => "one",
            };
            let remote_state = crate::remote::RemoteState {
                title: track.as_ref().map(|t| t.title.clone()).unwrap_or_else(|| "No track playing".to_string()),
                artist: track.as_ref().map(|t| t.artist_line()).unwrap_or_else(|| "BitChord".to_string()),
                album: track.as_ref().and_then(|t| t.album.as_ref().map(|a| a.name.clone())),
                cover_url: track.as_ref().and_then(|t| t.thumbs.last().map(|th| th.url.clone())),
                duration_secs: total,
                position_secs: pos,
                is_playing: self.playing(),
                volume: self.audio.volume(),
                shuffle: self.shuffle_mode(),
                repeat: repeat_str.to_string(),
            };
            srv.update_state(remote_state);
        }
    }
}



impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        dev_pace();
        self.sync_remote();
        self.lyric_view.release_hidden(ctx.cumulative_pass_nr());
        let now = ctx.input(|i| i.time);
        self.sync_look();

        // Smooth accent color transitions between tracks
        let target_accent = self.target_accent();
        if self.accent_curr != target_accent {
            let dt = ctx.input(|i| i.stable_dt).min(0.1);
            let factor = (dt * 8.0).min(1.0);
            let next = theme::lerp_color(self.accent_curr, target_accent, factor);
            // The last steps round to nothing: land there, or this asks for frames forever.
            self.accent_curr = if next == self.accent_curr { target_accent } else { next };
            ctx.request_repaint();
        }

        // Ctrl+B shortcut to toggle sidebar collapsed/expanded
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::B)) {
            self.sidebar_collapsed = !self.sidebar_collapsed;
        }

        self.pump(now);
        {
            let upcoming = self.queue.upcoming_many(3);
            let key: String = self.queue.current().map(|t| t.id.as_str()).into_iter()
                .chain(upcoming.iter().map(|t| t.id.as_str()))
                .collect::<Vec<_>>()
                .join("|");
            let preload_id = egui::Id::unique("queue-cover-preload-key");
            if ctx.data(|d| d.get_temp::<String>(preload_id).as_deref() != Some(key.as_str())) {
                ctx.data_mut(|d| d.insert_temp(preload_id, key));
                let bar_px = (56.0 * ctx.pixels_per_point()) as u32;
                for t in self.queue.current().into_iter().chain(upcoming) {
                    widgets::preload_cover(ctx, &t.thumbs, bar_px);
                    widgets::preload_cover(ctx, &t.thumbs, 544);
                }
            }
        }
        if let Some(due) = self.home_retry_at {
            let now_inst = std::time::Instant::now();
            if now_inst >= due {
                self.home_retry_at = None;
                self.home_loading = true;
                self.load_failed = false;
                self.backend.request(Req::Home(None));
            } else {
                ctx.request_repaint_after(due - now_inst);
            }
        }
        {
            let sp_retry_id = egui::Id::unique("sp-auto-retry");
            let acc = self.transfer.account.lock().unwrap().clone();
            match acc {
                crate::transfer::Account::Failed(ref err) if self.transfer.cookie().is_some() => {
                    let low = err.to_ascii_lowercase();
                    let needs_login = low.contains("expired") || low.contains("sign in") || low.contains("401") || low.contains("unauthorized") || low.contains("cookie");
                    if !needs_login {
                        let (mut tries, mut due) = ctx.data(|d| d.get_temp::<(u8, Option<std::time::Instant>)>(sp_retry_id).unwrap_or((0, None)));
                        let now_inst = std::time::Instant::now();
                        if due.is_none() && tries < 3 {
                            tries += 1;
                            let delay = std::time::Duration::from_secs(match tries { 1 => 3, 2 => 6, _ => 12 });
                            due = Some(now_inst + delay);
                            ctx.data_mut(|d| d.insert_temp(sp_retry_id, (tries, due)));
                            ctx.request_repaint_after(delay);
                        } else if let Some(at) = due {
                            if now_inst >= at {
                                ctx.data_mut(|d| d.insert_temp(sp_retry_id, (tries, None::<std::time::Instant>)));
                                self.transfer.retry_account(&self.backend);
                            } else {
                                ctx.request_repaint_after(at - now_inst);
                            }
                        }
                    }
                }
                crate::transfer::Account::SignedIn { .. } | crate::transfer::Account::SignedOut => {
                    ctx.data_mut(|d| d.remove::<(u8, Option<std::time::Instant>)>(sp_retry_id));
                }
                _ => {}
            }
        }
        self.skip_segments(ctx, now);
        // System media controls and taskbar buttons follow the player however it changed.
        let playing = self.playing() || self.buffering;
        if let Some(m) = &mut self.media {
            m.set_playing(playing);
        }
        self.request_lyric_extras();
        // Upload: files from the picker, or dropped onto the window.
        let mut files = self.picked_uploads.lock().unwrap().take().unwrap_or_default();
        files.extend(ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_owned()).filter(|p| !p.as_os_str().is_empty()).collect::<Vec<_>>()));
        if !files.is_empty() {
            self.upload_files(files);
        }
        transfer::poll(self, ctx, now);
        if self.details_open && self.right_tab == RightTab::Friends {
            let stale = self.friend_activity_last_fetch.is_none()
                || self.friend_activity_last_fetch.unwrap().elapsed() > std::time::Duration::from_secs(30);
            if stale {
                self.refresh_friend_activity(false);
            }
            if !self.friend_activity.is_empty() {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
        }
        if crate::deeplink::take_show() {
            self.show_window(ctx);
        }
        for code in crate::deeplink::take() {
            self.show_window(ctx);
            jam::open_link(self, code);
        }
        let mut bg = self.bg_actions.lock().unwrap();
        if !bg.is_empty() {
            self.actions.append(&mut bg);
        }
        drop(bg);
        for a in std::mem::take(&mut self.actions) {
            self.apply(a);
        }
        jam::tick(self);
        jam::dev_script(self, ctx, now);
        if self.page_changed < 0.0 {
            self.page_changed = now;
        }
        // Dev hook: YTM_NP_TOGGLE_AT=<secs>[,<secs>…] clicks the Lyrics chip at those times.
        if let Some(v) = dev_var("YTM_NP_TOGGLE_AT") {
            let times: Vec<f64> = v.split(',').filter_map(|t| t.parse().ok()).collect();
            let id = egui::Id::unique("dev-np-toggles");
            let done: usize = ctx.data(|d| d.get_temp(id)).unwrap_or(0);
            if let Some(&t) = times.get(done) {
                if now >= t {
                    ctx.data_mut(|d| d.insert_temp(id, done + 1));
                    self.np_tab = if self.np_tab == NpTab::Lyrics { NpTab::Art } else { NpTab::Lyrics };
                } else {
                    ctx.request_repaint_after(Duration::from_secs_f64(t - now));
                }
            }
        }
        fit_window_to_monitor(ctx);
        // Dev hook: YTM_MINI=<secs>[,<secs>…] switches between the mini player and the
        // full window at those times (YTM_MINI=1: the mini player after a second).
        if let Some(v) = dev_var("YTM_MINI") {
            let times: Vec<f64> = v.split(',').filter_map(|t| t.parse().ok()).collect();
            let id = egui::Id::unique("dev-mini");
            let done: usize = ctx.data(|d| d.get_temp(id)).unwrap_or(0);
            if let Some(&t) = times.get(done) {
                if now >= t {
                    ctx.data_mut(|d| d.insert_temp(id, done + 1));
                    self.mini.request(done.is_multiple_of(2));
                } else {
                    ctx.request_repaint_after(Duration::from_secs_f64((t - now).min(0.2)));
                }
            }
        }
        if let Some(on) = self.mini.take_request() {
            self.set_mini(ctx, on, now);
        }
        self.mini.tick(ctx, now);
        self.tray_window(ctx);
        self.window_hidden = self.tray.is_some() || ctx.input(|i| i.viewport().minimized == Some(true));
        self.sync_discord();
        self.sync_lastfm();
        self.sync_listenbrainz();
        self.sync_spotify_auto(ctx);
        self.sync_server_queue(ctx, now);
        self.sync_connect();
        if let Some(until) = self.sleep_until {
            let rem = until - now;
            if rem <= 0.0 {
                self.sleep_until = None;
                if self.playing() {
                    self.toggle();
                }
                self.toast("Sleep timer finished — playback paused");
            } else {
                ctx.request_repaint_after(Duration::from_secs_f64(rem.min(5.0)));
            }
        }
        self.tick_updates(ctx, now);
        if let Some(cur_id) = self.current_id().map(str::to_owned)
            && let Some(Target::Playlist(sid) | Target::Album(sid)) = &self.queue_source
            && !self.receiving(sid)
            && let Some(o) = self.opened(sid)
            && !o.c.tracks.is_empty()
            && !o.c.tracks.iter().any(|t| t.id == cur_id)
        {
            self.queue_source = None;
        }
        let np = widgets::NowPlaying {
            song: self.mix_hold().map(|h| h.track.id.clone()).or_else(|| self.current_id().map(str::to_owned)),
            source: self.queue_source.clone(),
            playing: self.playing() || self.buffering,
        };
        ctx.data_mut(|d| d.insert_temp(widgets::NowPlaying::id(), np));
        if let Some((_, t)) = &mut self.toast {
            if *t < 0.0 {
                *t = now;
            } else if now - *t > 4.5 {
                self.toast = None;
            }
        }
        // Frame pacing: idle costs nothing. The background drifts slowly, so ~15 fps
        // reads as smooth on pages; the now-playing view runs at 30 fps (25 on a page
        // showing the playing row's bars), and the synced
        // lyrics ask for every frame while they animate (the karaoke sweep must be
        // smooth). Each egui frame re-lays-out the UI, so frame rate is the main CPU cost.
        let playing = self.playing();
        if self.window_hidden {
            // In the tray or minimized: nothing to draw, only the player bookkeeping.
            if playing || self.buffering {
                ctx.request_repaint_after(Duration::from_millis(250));
            }
        } else if self.np_open && playing && !self.mini.busy() {
            ctx.request_repaint_after(Duration::from_millis(33));
        } else if playing && widgets::watched(ctx) && widgets::equalizer_shown(ctx) {
            // The playing row's bars need a steady rate to read as smooth.
            ctx.request_repaint_after(Duration::from_millis(33));
        } else if playing && self.anim_bg && widgets::watched(ctx) && shell::pages_bg_moves(self.look()) {
            ctx.request_repaint_after(Duration::from_millis(66));
        } else if playing || self.buffering {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.shortcuts(&ctx);
        let now = ctx.input(|i| i.time);
        let screen = ctx.content_rect();

        // Enforce solid background pre-fill so window resize never flashes black screen
        ui.painter().rect_filled(screen, 0.0, theme::bg());

        // Keep window within sane min-dimensions so UI never collapses
        if !self.fullscreen && !self.mini.busy() && (screen.width() < 760.0 || screen.height() < 480.0) {
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(egui::vec2(760.0, 480.0)));
        }

        self.sync_look();
        let look = self.look();
        // Now playing is dark; once it's most of the way up, so is the player bar under it.
        let was_np_id = egui::Id::unique("np-was-open");
        let prev_np_open = ctx.data(|d| d.get_temp::<bool>(was_np_id).unwrap_or(false));
        if self.np_open && !prev_np_open {
            ctx.data_mut(|d| {
                d.insert_temp(egui::Id::unique("np-queue-reset-scroll"), true);
                d.insert_temp(egui::Id::unique("np-lyrics-reset-scroll"), true);
            });
        }
        ctx.data_mut(|d| d.insert_temp(was_np_id, self.np_open));
        let np = theme::anim_bool(&ctx, "np-open", self.np_open && self.current().is_some(), 0.42);
        let light = self.light_pages(&ctx) && np < 0.5 && !self.fullscreen;
        theme::set_mode(&ctx, light);
        crate::glass::set_frame_glass(&ctx, if self.liquid_glass { self.glass.as_ref() } else { None });
        if self.chrome_applied.as_deref() != Some(look.id.as_str()) {
            if self.chrome_applied.is_none() {
                ctx.add_texture_loader(Arc::new(crate::images::Textures::default()));
            }
            theme::apply_chrome(&ctx, look);
            self.chrome_applied = Some(look.id.clone());
        }
        let accent = self.accent_color();
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("accent"), accent));
        theme::apply_selection(&ctx, accent);
        if let Some(sp_arts) = self.spotify_playlist_art_map() {
            ctx.data_mut(|d| d.insert_temp(widgets::sp_playlist_arts_id(), sp_arts));
        }
        let app_style = &look.app;
        // Once now playing has slid all the way up it hides everything but the player
        // bar, so the pages and the full-screen background under it aren't drawn.
        let covered = !self.fullscreen && np >= 1.0;
        let bar_strip = egui::Rect::from_min_max(egui::pos2(screen.left(), screen.bottom() - self.bar_height()), screen.max);
        let chrome_bounds = (!self.fullscreen && !covered).then(|| (screen.top() + super::ui::titlebar::HEIGHT + 52.0, bar_strip.top()));
        widgets::set_chrome_bounds(&ctx, chrome_bounds);
        titlebar::set_fullscreen(&ctx, self.fullscreen);
        // The mini player, or nothing but the background while the window changes size.
        let layout = self.mini.layout(&ctx);
        // The strip's window is cut to the same corner as the artwork it frames; the
        // full window keeps its corners.
        crate::fullscreen::set_rounded((layout == mini::Layout::Mini).then(|| (theme::thumb_radius() + 1.0) * ctx.pixels_per_point()));
        if layout != mini::Layout::Full {
            shell::background(self, ui, screen, now, None);
            if layout == mini::Layout::Mini {
                mini::strip(self, ui, now);
                titlebar::resize_sides(&ctx);
                // "Sign in to like songs" and such: shown here too, not timed out unseen.
                shell::toast(self, &ctx, now);
                self.mini.fade_in(&ctx, now, shell::base_color(self));
            }
            dev_screenshot(&ctx, now);
            return;
        }
        shell::background(self, ui, screen, now, covered.then_some(bar_strip));
        if !self.fullscreen && !covered {
            // The top of the window, down to the search box's row: what's on it comes after.
            titlebar::drag_area(ui, egui::Rect::from_min_size(screen.min, egui::vec2(screen.width(), titlebar::HEIGHT)), "main");
        }
        let nav_right = if !self.fullscreen && !covered {
            // The sidebar nav panel sits above the full-width player bar
            use crate::preset::SidebarStyle;
            let side_alpha = app_style.sidebar_alpha.clamp(0.0, 1.0);
            // The logo's row is 32 points tall.
            let side_margin = egui::Margin { left: 14, right: 14, top: titlebar::top_margin(16, 32.0), bottom: 4 };
            let side_frame = match app_style.sidebar {
                SidebarStyle::Glass => egui::Frame::new()
                    .fill(theme::side(side_alpha.max(0.35)))
                    .inner_margin(side_margin),
                SidebarStyle::Transparent => egui::Frame::new().inner_margin(side_margin),
                SidebarStyle::Solid => egui::Frame::new()
                    .fill(look.solid())
                    .inner_margin(side_margin),
                SidebarStyle::Floating => egui::Frame::new()
                    .fill(theme::side(side_alpha.max(0.35)))
                    .inner_margin(egui::Margin::symmetric(12, 14)),
            };
            let collapse = shell::sidebar_collapse(self, &ctx);
            let target_w = self.sidebar_width.clamp(200.0, 420.0);
            let is_collapsed = self.sidebar_collapsed || collapse > 0.002;
            let current_w = if is_collapsed {
                shell::RAIL_W + (target_w - shell::RAIL_W) * (1.0 - collapse)
            } else {
                target_w
            };

            let nav_panel = egui::Panel::left("nav");
            let nav_panel = if is_collapsed {
                nav_panel.resizable(false).exact_size(current_w)
            } else {
                nav_panel.resizable(true)
                    .size_range(160.0..=420.0)
                    .default_size(target_w)
            };

            let res = nav_panel
                .frame(side_frame)
                .show_separator_line(false)
                .show(ui, |ui| shell::sidebar(self, ui));

            let w = res.response.rect.width();
            if !is_collapsed && collapse <= 0.01 {
                if w < 160.0 {
                    self.sidebar_collapsed = true;
                } else if w >= 190.0 {
                    self.sidebar_width = w.clamp(200.0, 420.0);
                }
            }
            res.response.rect.right()
        } else {
            screen.left()
        };
        if !self.fullscreen && !covered {
            let right_fill = theme::side(app_style.sidebar_alpha.clamp(0.0, 1.0).max(0.35));
            let drawer_top = (titlebar::top_margin(14, 42.0) + 50).min(127);
            let q = theme::anim_bool(&ctx, "queue-drawer", self.queue_open && !self.np_open, 0.25);
            if q > 0.01 {
                let target_w = self.queue_width.clamp(240.0, 480.0);
                let qp = egui::Panel::right("queue");
                let qp = if q < 0.99 {
                    qp.resizable(false).exact_size(target_w * q)
                } else {
                    qp.resizable(true).size_range(240.0..=480.0).default_size(target_w)
                };
                let resp = qp
                    .frame(egui::Frame::new()
                        .fill(right_fill)
                        .outer_margin(egui::Margin { left: 0, right: 0, top: drawer_top, bottom: 0 })
                        .inner_margin(egui::Margin::same(14)))
                    .show_separator_line(false)
                    .show(ui, |ui| shell::queue_drawer(self, ui));
                let w = resp.response.rect.width();
                if q >= 0.99 && w >= 240.0 {
                    self.queue_width = w.clamp(240.0, 480.0);
                }
            }
            let d = theme::anim_bool(&ctx, "np-details-drawer", self.details_open && !self.np_open, 0.25);
            if d <= 0.01 {
                ctx.data_mut(|data| data.insert_temp(egui::Id::unique("np-details-reset-scroll"), true));
            }
            if d > 0.01 {
                let target_w = self.details_width.clamp(230.0, 480.0);
                let dp = egui::Panel::right("np-details");
                let dp = if d < 0.99 {
                    dp.resizable(false).exact_size(target_w * d)
                } else {
                    dp.resizable(true).size_range(220.0..=480.0).default_size(target_w)
                };
                let resp = dp
                    .frame(egui::Frame::new()
                        .fill(right_fill)
                        .outer_margin(egui::Margin { left: 0, right: 0, top: drawer_top, bottom: 0 })
                        .inner_margin(egui::Margin::same(14)))
                    .show_separator_line(false)
                    .show(ui, |ui| details::details_panel(self, ui));
                let w = resp.response.rect.width();
                if d >= 0.99 && w >= 220.0 {
                    self.details_width = w.clamp(230.0, 480.0);
                }
            }
            let top_y = screen.top() + titlebar::top_margin(14, 42.0) as f32;
            let right_drawer_open = (self.queue_open || self.details_open) && !self.np_open;
            let right_margin = if right_drawer_open { 10 } else { 28 };
            egui::CentralPanel::default()
                .frame(egui::Frame::new().inner_margin(egui::Margin { left: 28, right: right_margin, top: titlebar::top_margin(14, 42.0), bottom: 0 }))
                .show(ui, |ui| {
                    ui.scope(|ui| pages::page(self, ui, now));
                });
            let top_rect = egui::Rect::from_min_max(
                egui::pos2(nav_right + 28.0, top_y),
                egui::pos2(screen.right() - 28.0, top_y + 44.0),
            );
            egui::Area::new(egui::Id::unique("main-top-bar"))
                .order(egui::Order::Middle)
                .fixed_pos(top_rect.min)
                .show(&ctx, |ui| {
                    ui.set_clip_rect(egui::Rect::from_min_max(
                        egui::pos2(nav_right.max(screen.left()), screen.top()),
                        egui::pos2(screen.right(), top_y + 66.0),
                    ));
                    ui.allocate_ui_with_layout(top_rect.size(), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        shell::top_bar(self, ui, top_rect);
                    });
                });
            let bar_h = self.bar_height();
            let bar_rect = egui::Rect::from_min_max(
                egui::pos2(screen.left(), screen.bottom() - bar_h),
                egui::pos2(screen.right(), screen.bottom()),
            );
            egui::Area::new(egui::Id::unique("player-bar-overlay"))
                .order(egui::Order::Middle)
                .fixed_pos(bar_rect.min)
                .show(&ctx, |ui| {
                    ui.set_min_size(bar_rect.size());
                    ui.set_max_size(bar_rect.size());
                    shell::player_bar(self, ui, now, true);
                });
        }
        if np > 0.001 {
            let pages = theme::set_mode(&ctx, false);
            nowplaying::overlay(self, &ctx, now);
            theme::set_mode(&ctx, pages);
        }
        let drag_song_key = egui::Id::unique("song-drag-payload");
        if let Some(ds) = ctx.data(|d| d.get_temp::<Option<Track>>(drag_song_key).flatten()) {
            if ctx.input(|i| i.pointer.any_down()) {
                if let Some(p) = ctx.input(|i| i.pointer.interact_pos().or(i.pointer.hover_pos())) {
                    egui::Area::new(egui::Id::unique("song-drag-preview"))
                        .order(egui::Order::Tooltip)
                        .interactable(false)
                        .constrain(false)
                        .fixed_pos(p + egui::vec2(14.0, 14.0))
                        .show(&ctx, |ui| {
                            egui::Frame::new()
                                .fill(theme::panel(0.92))
                                .stroke(egui::Stroke::new(1.0, theme::glass(0.20)))
                                .corner_radius(10.0)
                                .inner_margin(egui::Margin::symmetric(10, 6))
                                .show(ui, |ui| {
                                    ui.set_max_width(260.0);
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(format!("+  {}", ds.title))
                                                .font(theme::semibold(12.5))
                                                .color(theme::text()),
                                        )
                                        .wrap_mode(egui::TextWrapMode::Truncate),
                                    );
                                });
                        });
                }
            } else {
                ctx.data_mut(|d| d.insert_temp(drag_song_key, None::<Track>));
            }
        }
        self.draw_dialog(&ctx);
        playlist_sync::render_conflict_popup(self, &ctx);
        devices_dialog::devices_dialog(self, &ctx);
        notes::card(self, &ctx);
        notes::update_card(self, &ctx);
        notes::dialog(self, &ctx);
        if let Some(url) = self.share_pending.take() { ctx.copy_text(url); }
        shell::suggestions(self, &ctx);
        shell::toast(self, &ctx, now);

        // The player keeps the window buttons too: the top right stays the window's.
        titlebar::window_buttons(&ctx);
        titlebar::resize_edges(&ctx);
        // Back from the mini player.
        self.mini.fade_in(&ctx, now, shell::base_color(self));

        if dev_var("YTM_THEME_TOUR").is_some() {
            self.theme_tour(&ctx, now);
        } else {
            dev_screenshot(&ctx, now);
        }
    }

    /// Dev hook: `YTM_FAKE_POINTER=x,y` parks a synthetic pointer there, for testing
    /// hover behaviour without touching the real mouse.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // Dev hook: YTM_FAKE_WHEEL="secs,notches" injects one wheel event, for testing.
        if let Some((at, n)) = dev_var("YTM_FAKE_WHEEL").and_then(|v| {
            let (a, n) = v.split_once(',')?;
            Some((a.parse::<f64>().ok()?, n.parse::<f32>().ok()?))
        }) {
            let fired = egui::Id::unique("dev-wheel-fired");
            let t = raw.time.unwrap_or(0.0);
            if t >= at && !ctx.data(|d| d.get_temp::<bool>(fired).unwrap_or(false)) {
                ctx.data_mut(|d| d.insert_temp(fired, true));
                raw.events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: egui::vec2(0.0, -n),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                    source: egui::MouseWheelSource::Wheel,
                });
            } else if t < at {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
        smooth_wheel(self, ctx, raw);
        if let Some((x, y)) = dev_var("YTM_FAKE_POINTER").and_then(|v| {
            let (x, y) = v.split_once(',')?;
            Some((x.trim().parse::<f32>().ok()?, y.trim().parse::<f32>().ok()?))
        }) {
            raw.events.retain(|e| !matches!(e, egui::Event::PointerMoved(_) | egui::Event::PointerGone));
            raw.events.push(egui::Event::PointerMoved(egui::pos2(x, y)));
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if std::env::var_os("YTM_MUTE").is_none() {
            storage.set_string("volume", self.audio.volume().to_string());
        }
        let repeat = match self.queue.repeat {
            Repeat::Off => "off",
            Repeat::All => "all",
            Repeat::One => "one",
        };
        storage.set_string("repeat", repeat.into());
        let b = |v: bool| if v { "1" } else { "0" }.to_owned();
        storage.set_string("autoplay", b(self.autoplay));
        storage.set_string("anti_ai_filter", b(self.anti_ai_filter));
        storage.set_string("recent_searches", serde_json::to_string(&self.recent_searches).unwrap_or_default());
        storage.set_string("jam_name", self.jam.name.clone());
        let cache = self.logged_in.then(|| AccountCache {
            name: self.account_name.clone(),
            avatar: self.account_avatar.clone(),
            playlists: self.library.as_ref().map(|l| l.playlists.clone()).or_else(|| self.sidebar_cache.clone()).unwrap_or_default(),
        });
        storage.set_string("account_cache", cache.and_then(|c| serde_json::to_string(&c).ok()).unwrap_or_default());
        storage.set_string("normalize", b(self.normalize));
        storage.set_string("log_volume", b(self.log_volume));
        storage.set_string("high_quality", b(self.high_quality));
        storage.set_string("play_songs", b(self.play_songs));
        let folder = crate::downloads::folder();
        storage.set_string("download_dir", if folder == crate::downloads::default_folder() { String::new() } else { folder.display().to_string() });
        let (device, device_name) = self.output_device.clone().unzip();
        storage.set_string("output_device", device.unwrap_or_default());
        storage.set_string("output_device_name", device_name.unwrap_or_default());
        // eframe has just saved the window's geometry. Minimized or in the tray that's
        // 0×0 at -32000, which would reopen as a speck: keep the last real one instead.
        if self.window_hidden {
            if let Some(w) = &self.good_window {
                storage.set_string("window", w.clone());
            }
        } else {
            self.good_window = storage.get_string("window");
        }
        // In the mini player, the full window's place is the one to reopen at.
        self.mini.save(storage);
        if let Some(w) = self.mini.full_window() {
            storage.set_string("window", w.clone());
            self.good_window = Some(w);
        }
        storage.set_string("close_to_tray", b(self.close_to_tray));
        storage.set_string("show_downloads", b(self.show_downloads));
        storage.set_string("playlists_first", b(self.playlists_first));
        storage.set_string("sidebar_collapsed", b(self.sidebar_collapsed));
        // The sidebar's playlist order, completed with any playlist that appeared since
        // it was last changed (so a drag can place them all).
        if let Some(l) = &self.library {
            for c in &l.playlists {
                if let Target::Playlist(id) = &c.target
                    && !self.playlist_order.contains(id)
                {
                    self.playlist_order.push(id.clone());
                }
            }
        }
        storage.set_string("playlist_order", self.playlist_order.join("\n"));
        storage.set_string("hidden_playlists", self.hidden_playlists.iter().cloned().collect::<Vec<_>>().join("\n"));
        storage.set_string("spotify_excluded_playlists", self.spotify_excluded_playlists.iter().cloned().collect::<Vec<_>>().join("\n"));
        storage.set_string("playlist_decisions", serde_json::to_string(&self.playlist_decisions).unwrap_or_default());
        // Pretend versions (dev hook) mustn't decide the real "what's new".
        if std::env::var_os("YTM_UPDATE_AS").is_none() {
            storage.set_string("last_version", crate::update::current_version());
        }
        storage.set_string("discord_enabled", b(self.discord_enabled));
        if dev_var("YTM_APPEARANCE").is_none() {
            storage.set_string("appearance", self.appearance.key().to_owned());
        }
        if std::env::var_os("YTM_THEME").is_none() {
            storage.set_string("theme", self.theme_id.clone());
        }
        if dev_var("YTM_FONT").is_none() {
            storage.set_string("font", theme::font_choice());
        }
        storage.set_string("anim_bg", b(self.anim_bg));
        storage.set_string("reactive_bg", b(self.reactive_bg));
        if dev_var("YTM_STATION_BG").is_none() {
            storage.set_string("station_bg", self.station_bg.key().to_owned());
        }
        storage.set_string("liquid_glass_opt", b(self.liquid_glass));
        storage.set_string("cover_glow", b(self.cover_glow));
        storage.set_string("signature_api", self.signature_api.clone());
        storage.set_string("hires_source", self.hires_sources.join("\n"));
        storage.set_string("prefer_atmos", b(self.prefer_atmos));
        storage.set_string("sponsorblock", b(self.sponsorblock));
        storage.set_string("crossfade", b(self.crossfade));
        storage.set_string("automix", b(self.automix));
        storage.set_string("automix_order", b(self.automix_order));
        storage.set_string("crossfade_secs", self.crossfade_secs.to_string());
        storage.set_string("eq", b(self.eq_on));
        storage.set_string("eq_gains", self.eq_gains.map(|g| g.to_string()).join(","));
        storage.set_string("eq_no_clip", b(self.eq_no_clip));
        storage.set_string("spotify_two_way_sync", b(self.spotify_two_way_sync));
        storage.set_string("spotify_sync_playlists", b(self.spotify_sync_playlists));
        storage.set_string("spotify_sync_artists", b(self.spotify_sync_artists));
        storage.set_string("show_roman", b(self.show_roman));
        storage.set_string("show_trans", b(self.show_trans));
        storage.set_string("show_karaoke_button", b(self.show_karaoke_button));
        storage.set_string("nerd_stats", b(self.nerd_stats));
        storage.set_string("blocked_tracks", serde_json::to_string(&self.blocked_tracks).unwrap_or_default());
        storage.set_string("playlist_mru", serde_json::to_string(&self.playlist_mru).unwrap_or_default());
        storage.set_string("list_sorts", serde_json::to_string(&self.list_sorts).unwrap_or_default());
        storage.set_string("blocked_artists", serde_json::to_string(&self.blocked_artists).unwrap_or_default());
        let qsrc = match &self.queue_source {
            Some(Target::Playlist(id)) => format!("playlist:{id}"),
            Some(Target::Album(id)) => format!("album:{id}"),
            Some(Target::Artist(id)) => format!("artist:{id}"),
            _ => String::new(),
        };
        storage.set_string("queue_source", qsrc);
        // Background test runs mustn't change the listener's sources or per-song picks.
        if std::env::var_os("YTM_BACKGROUND").is_none() || std::env::var_os("YTM_SAVE_SESSION").is_some() {
            self.lyric_prefs.save(storage);
        }
        storage.set_string("np_art", b(self.np_tab == NpTab::Art));
        // Background test runs leave the user's real "last song" alone unless asked.
        let test_run = std::env::var_os("YTM_BACKGROUND").is_some() && std::env::var_os("YTM_SAVE_SESSION").is_none();
        if let Some(s) = self.session_json().filter(|_| !test_run) {
            storage.set_string(SESSION_KEY, s);
        }
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        if let (Some(bg), Some(gl)) = (&self.bg, gl) {
            bg.destroy(gl);
        }
        if let (Some(water), Some(gl)) = (&self.water, gl) {
            water.destroy(gl);
        }
        if let (Some(glass), Some(gl)) = (&self.glass, gl) {
            glass.destroy(gl);
        }
        crate::deeplink::stop();
        // A downloaded update installs only when the user restarted for it; nothing is
        // installed behind their back as the app closes.
        let update_ready = self.updater.as_ref().is_some_and(|u| matches!(u.state(), crate::update::State::Ready { .. }));
        if let Some(u) = &self.updater
            && self.restart_for_update
        {
            u.install(true);
        }
        if self.restart_app && !update_ready {
            relaunch();
        }
    }
}

const SESSION_KEY: &str = "session";

fn parse_gains(s: &str) -> Option<crate::audio::eq::Gains> {
    let mut out = [0.0; 10];
    let mut parts = s.split(',');
    for g in &mut out {
        *g = parts.next()?.trim().parse::<f32>().ok().filter(|v| v.is_finite())?.clamp(-crate::audio::eq::MAX_DB, crate::audio::eq::MAX_DB);
    }
    parts.next().is_none().then_some(out)
}

/// Start this exe again once this process has saved and exited.
fn relaunch() {
    let Ok(exe) = std::env::current_exe() else { return };
    log::info!("restarting");
    let _ = std::process::Command::new(exe).spawn();
}

/// What the sidebar and the account button show, kept for the next launch.
#[derive(serde::Serialize, serde::Deserialize)]
struct AccountCache {
    name: Option<String>,
    avatar: Option<String>,
    playlists: Vec<Card>,
}

/// What's saved between launches so the player picks up where it left off.
#[derive(serde::Serialize, serde::Deserialize)]
struct Session {
    queue: Vec<Track>,
    index: usize,
    position_ms: u64,
    duration_ms: u64,
    #[serde(default)]
    listened_at: u64,
    /// The song version that was playing for the current music video: the position is its.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    playing_as: Option<Track>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    station: Option<String>,
}

/// The song version playing in place of the music video `listed`, in play `generation`.
struct PlayingAs {
    generation: u64,
    listed: String,
    song: Track,
}


/// A restored window size can exceed the monitor (e.g. saved after maximizing),
/// leaving the player bar partly off-screen. Once at startup, maximize instead.
fn fit_window_to_monitor(ctx: &egui::Context) {
    let done = egui::Id::unique("fit-window-checked");
    if ctx.data(|d| d.get_temp::<bool>(done).unwrap_or(false)) {
        return;
    }
    if std::env::var_os("YTM_BACKGROUND").is_some() {
        // eframe re-applies the saved (often maximized) window state regardless of the
        // builder, so push the test window off-screen here, before it's ever shown.
        ctx.data_mut(|d| d.insert_temp(done, true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(-4000.0, 0.0)));
        // YTM_SIZE=WxH tests other window sizes (e.g. the narrow layout).
        let size = std::env::var("YTM_SIZE").ok().and_then(|v| {
            let (w, h) = v.split_once('x')?;
            Some(egui::vec2(w.parse().ok()?, h.parse().ok()?))
        });
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size.unwrap_or(egui::vec2(1920.0, 1057.0))));
        return;
    }
    let (outer, monitor, maximized) = ctx.input(|i| (i.viewport().outer_rect, i.viewport().monitor_size, i.viewport().maximized));
    let (Some(outer), Some(monitor)) = (outer, monitor) else { return };
    ctx.data_mut(|d| d.insert_temp(done, true));
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, monitor);
    // A saved size below the minimum (closed while minimized saves a tiny one, which
    // eframe restores as-is) would open a window too small to see: start over centred.
    let min = egui::Vec2::from(crate::MIN_SIZE);
    if maximized != Some(true) && (outer.width() < min.x || outer.height() < min.y) {
        let size = egui::Vec2::from(crate::DEFAULT_SIZE).min(monitor * 0.9).max(min);
        log::info!("window {outer:?} is below the minimum size; resetting to {size:?}");
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(((monitor - size) / 2.0).max(egui::Vec2::ZERO).to_pos2()));
        return;
    }
    // A little slack for the invisible resize borders Windows adds around the frame.
    if maximized != Some(true) && !screen.expand(12.0).contains_rect(outer) {
        log::info!("window {outer:?} exceeds monitor {monitor:?}; maximizing");
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
    }
}

/// Smooth scrolling: mouse-wheel notches (line units) are collected and replayed as
/// small pixel steps with an exponential ease-out (~0.3 s glide), like browsers do.
/// Touchpads already report smooth pixel deltas and pass through untouched, as does
/// Ctrl+wheel zoom.
fn smooth_wheel(app: &mut App, ctx: &egui::Context, raw: &mut egui::RawInput) {
    const NOTCH_PX: f32 = 70.0;
    const GLIDE: f32 = 0.06; // time constant, seconds (settles in ~0.18 s)
    let viewport_h = raw.screen_rect.map_or(800.0, |r| r.height());
    raw.events.retain(|e| match e {
        egui::Event::MouseWheel { unit, delta, modifiers, .. } if !modifiers.command && !modifiers.ctrl => {
            let px = match unit {
                egui::MouseWheelUnit::Line => *delta * NOTCH_PX,
                egui::MouseWheelUnit::Page => *delta * viewport_h * 0.8,
                egui::MouseWheelUnit::Point => return true,
            };
            // Reversing direction cancels the remaining glide instead of fighting it.
            if app.wheel_pending.y * px.y < 0.0 || app.wheel_pending.x * px.x < 0.0 {
                app.wheel_pending = egui::Vec2::ZERO;
            }
            app.wheel_pending += px;
            app.wheel_mods = *modifiers;
            false
        }
        _ => true,
    });
    if app.wheel_pending.length() < 0.5 {
        app.wheel_pending = egui::Vec2::ZERO;
        return;
    }
    let dt = raw.predicted_dt.clamp(0.001, 0.05);
    let step = app.wheel_pending * (1.0 - (-dt / GLIDE).exp());
    app.wheel_pending -= step;
    raw.events.push(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: step,
        phase: egui::TouchPhase::Move,
        modifiers: app.wheel_mods,
        source: egui::MouseWheelSource::Wheel,
    });
    ctx.request_repaint();
}

/// Fisher-Yates with a clock-seeded xorshift; shuffling doesn't need a real RNG crate.
pub fn shuffle<T>(v: &mut [T]) {
    let mut x = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0x9e37_79b9_7f4a_7c15, |d| d.as_nanos() as u64)
        | 1;
    for i in (1..v.len()).rev() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        v.swap(i, (x % (i as u64 + 1)) as usize);
    }
}

/// Whether this is the installed or the portable app (updates only apply there). It
/// can't change while running, and the check touches the disk, so it runs once.
fn updatable() -> bool {
    static UPDATABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *UPDATABLE.get_or_init(|| cfg!(windows) || crate::update::installed() || crate::update::portable_dir().is_some())
}

pub fn fmt_time(secs: u32) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

#[cfg(test)]
mod session_tests {
    use super::*;

    #[test]
    fn sessions_saved_before_song_versions_still_load() {
        let old = r#"{"queue":[{"id":"a","title":"A","artists":[],"album":null,"duration":null,"thumbs":[],"track_nr":null,"plays":null}],"index":0,"position_ms":5000,"duration_ms":0}"#;
        let s: Session = serde_json::from_str(old).unwrap();
        assert!(!s.queue[0].music_video && s.playing_as.is_none());
        // A song (or a session without a song version) saves as before, so an older
        // version, or a jam guest on one, reads it too.
        let saved = serde_json::to_string(&s).unwrap();
        assert!(!saved.contains("music_video") && !saved.contains("playing_as"), "{saved}");
        let video = Track { music_video: true, ..s.queue[0].clone() };
        let back: Track = serde_json::from_str(&serde_json::to_string(&video).unwrap()).unwrap();
        assert!(back.music_video);
    }
}
