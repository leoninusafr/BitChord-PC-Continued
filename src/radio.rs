//! Stations: a saved way of picking songs rather than a saved list of them. A few songs
//! set the style, and YouTube Music's radios for those songs are blended into an endless
//! queue. What played lately is kept too, so it can be steered (and isn't repeated).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::model::{Thumb, Track};

pub const MAX_HISTORY: usize = 80;
/// Fewer new songs than this, and the search widens (see `Req::Station`).
pub const ENOUGH: usize = 15;
const FILE_NAME: &str = "saved_radios.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Station {
    pub id: String,
    pub name: String,
    /// The songs that set the style.
    pub seeds: Vec<Track>,
    /// What it played, the latest first.
    #[serde(default)]
    pub history: Vec<Track>,
    #[serde(default)]
    pub blocked_ids: HashSet<String>,
    #[serde(default)]
    pub thumbs: Vec<Thumb>,
    #[serde(default)]
    pub updated_at: u64,
    /// Which colours its picture has (see `pick_colors`).
    #[serde(default)]
    pub colors: Option<u8>,
    /// How its picture is made; without one, its songs' covers decide.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<crate::sleeve::Style>,
}

/// How many sets of colours there are for stations' pictures.
pub const COLORS: u8 = 10;

/// Give stations without colours the ones the fewest others have.
pub fn pick_colors(stations: &mut [Station]) {
    for i in 0..stations.len() {
        if stations[i].colors.is_none() {
            let used = |c: u8| stations.iter().filter(|s| s.colors == Some(c)).count();
            stations[i].colors = (0..COLORS).min_by_key(|c| used(*c));
        }
    }
}

/// The song whatever its version or upload: "Midnight City (Remastered)" is "Midnight City".
fn same_song(t: &Track) -> (String, String) {
    let title = t.title.to_lowercase();
    let short = title.split(['(', '[']).next().unwrap_or_default().split(" - ").next().unwrap_or_default().trim().to_owned();
    (if short.is_empty() { title } else { short }, t.artists.first().map(|a| a.name.to_lowercase()).unwrap_or_default())
}

impl Station {
    pub fn new(seed: Track, history: Vec<Track>) -> Self {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let mut seen = HashSet::from([seed.id.clone()]);
        let history = history.into_iter().filter(|t| seen.insert(t.id.clone())).take(MAX_HISTORY).collect();
        Self {
            id: format!("radio:{}", now.as_millis()),
            name: seed.title.clone(),
            thumbs: seed.thumbs.clone(),
            seeds: vec![seed],
            history,
            blocked_ids: HashSet::new(),
            updated_at: now.as_secs(),
            colors: None,
            look: None,
        }
    }

    pub fn is_seed(&self, track_id: &str) -> bool {
        self.seeds.iter().any(|t| t.id == track_id)
    }

    /// Its picture, made from the covers of the songs that shape it.
    pub fn picture(&self) -> String {
        let covers: Vec<String> = self.seeds.iter().filter_map(|t| crate::model::pick(&t.thumbs, 120)).map(|u| crate::model::sized(u, 226)).collect();
        crate::sleeve::uri(&self.id, self.look, &covers.iter().map(String::as_str).collect::<Vec<_>>())
    }

    /// "The Weeknd, M83 and Kavinsky": who the songs it's based on are by.
    pub fn sounds_like(&self) -> String {
        let mut names: Vec<&str> = Vec::new();
        for name in self.seeds.iter().filter_map(|t| t.artists.first()).map(|a| a.name.as_str()) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        match names.as_slice() {
            [] => self.name.clone(),
            [a] => (*a).to_owned(),
            [a, b] => format!("{a} and {b}"),
            [a, b, c] => format!("{a}, {b} and {c}"),
            [a, b, c, ..] => format!("{a}, {b}, {c} and more"),
        }
    }

    /// Let `track` help set the style: false when it already does.
    pub fn add_seed(&mut self, track: Track) -> bool {
        if self.is_seed(&track.id) {
            return false;
        }
        self.history.retain(|t| t.id != track.id);
        self.blocked_ids.remove(&track.id);
        self.seeds.push(track);
        self.touch();
        true
    }

    /// Take a song out of the ones that set the style. The last one stays: without any,
    /// there's nothing to go by.
    pub fn remove_seed(&mut self, track_id: &str) -> bool {
        let Some(pos) = self.seeds.iter().position(|t| t.id == track_id).filter(|_| self.seeds.len() > 1) else { return false };
        let removed = self.seeds.remove(pos);
        self.thumbs = self.seeds[0].thumbs.clone();
        self.record_play(&removed);
        self.touch();
        true
    }

    pub fn record_play(&mut self, track: &Track) {
        if self.is_seed(&track.id) || self.blocked_ids.contains(&track.id) {
            return;
        }
        self.history.retain(|t| t.id != track.id);
        self.history.insert(0, track.clone());
        self.history.truncate(MAX_HISTORY);
        self.touch();
    }

    /// Never play this song here again.
    pub fn block(&mut self, track_id: &str) {
        self.history.retain(|t| t.id != track_id);
        self.blocked_ids.insert(track_id.to_owned());
        self.touch();
    }

    fn touch(&mut self) {
        self.updated_at = unix_now();
    }
}

pub fn load_all(data_dir: &Path) -> Vec<Station> {
    let path = data_dir.join(FILE_NAME);
    let Ok(json) = std::fs::read_to_string(&path) else { return Vec::new() };
    match serde_json::from_str::<Vec<Station>>(&json) {
        Ok(mut list) => {
            list.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
            pick_colors(&mut list);
            list
        }
        Err(e) => {
            // The next save would overwrite it: keep a copy to recover from.
            log::warn!("stations: {} can't be read ({e}); kept as .bak", path.display());
            let _ = std::fs::copy(&path, path.with_extension("json.bak"));
            Vec::new()
        }
    }
}

pub fn save_all(data_dir: &Path, stations: &[Station]) {
    let path = data_dir.join(FILE_NAME);
    // Written beside it and moved over, so a crash midway can't lose them all.
    let tmp = path.with_extension("json.tmp");
    let saved = serde_json::to_string_pretty(stations)
        .map_err(std::io::Error::other)
        .and_then(|json| std::fs::write(&tmp, json))
        .and_then(|()| std::fs::rename(&tmp, &path));
    if let Err(e) = saved {
        log::warn!("stations: couldn't save: {e}");
    }
}

/// The next songs, best first, out of the radios of several songs: one that turns up in
/// more than one of them fits best. `exclude` is left out (already queued), and `recent`
/// only comes when little else is left. The same artist doesn't play twice in a row while
/// there's someone else to play.
pub fn pick_songs(radios: &[Vec<Track>], seeds: &[Track], blocked: &HashSet<String>, exclude: &HashSet<String>, recent: &HashSet<String>) -> Vec<Track> {
    pick_songs_at(radios, seeds, blocked, exclude, recent, unix_now())
}

fn pick_songs_at(radios: &[Vec<Track>], seeds: &[Track], blocked: &HashSet<String>, exclude: &HashSet<String>, recent: &HashSet<String>, salt: u64) -> Vec<Track> {
    let seed_artists: HashSet<String> = seeds.iter().flat_map(|t| &t.artists).map(|a| a.name.to_lowercase()).collect();
    let mut scores: HashMap<&str, (i32, &Track)> = HashMap::new();
    for radio in radios {
        let mut seen = HashSet::new();
        for (pos, track) in radio.iter().enumerate() {
            let id = track.id.as_str();
            if track.music_video || seeds.iter().any(|s| s.id == id) || blocked.contains(id) || exclude.contains(id) || !seen.insert(id) {
                continue;
            }
            let place = (50 - pos as i32).max(0);
            match scores.get_mut(id) {
                Some((score, _)) => *score += 100 + place / 2,
                None => {
                    let known = track.artists.iter().any(|a| seed_artists.contains(&a.name.to_lowercase()));
                    // Small enough to only reorder songs that fit about equally well.
                    let jitter = (id.bytes().fold(salt, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u64)) % 17) as i32;
                    let score = 100 + place + if known { 25 } else { 0 } + jitter - if recent.contains(id) { 1000 } else { 0 };
                    scores.insert(id, (score, track));
                }
            }
        }
    }
    let mut ranked: Vec<(i32, &Track)> = scores.into_values().collect();
    ranked.sort_by(|(a, x), (b, y)| b.cmp(a).then_with(|| x.id.cmp(&y.id)));
    // One version of each song, and none of the ones that set the style.
    let mut versions: HashSet<_> = seeds.iter().map(same_song).collect();
    let mut left: Vec<&Track> = ranked.into_iter().map(|(_, t)| t).filter(|t| versions.insert(same_song(t))).collect();
    let mut picked: Vec<Track> = Vec::with_capacity(left.len());
    while !left.is_empty() {
        let last = picked.last().and_then(|t| t.artists.first()).map(|a| a.name.as_str());
        // Only a little way down: a fitting song isn't traded for a poor one.
        let i = left.iter().take(8).position(|t| t.artists.first().map(|a| a.name.as_str()) != last).unwrap_or(0);
        picked.push(left.remove(i).clone());
    }
    picked
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Link;

    fn song(id: &str, artist: &str) -> Track {
        Track { id: id.into(), title: id.into(), artists: vec![Link { name: artist.into(), id: None }], album: None, duration: None, thumbs: vec![], track_nr: None, plays: None, music_video: false }
    }

    fn set(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    fn pick(radios: &[Vec<Track>], seeds: &[Track], blocked: &[&str], exclude: &[&str], recent: &[&str]) -> Vec<String> {
        pick_songs_at(radios, seeds, &set(blocked), &set(exclude), &set(recent), 7).into_iter().map(|t| t.id).collect()
    }

    #[test]
    fn songs_that_fit_several_seeds_come_first() {
        let radios = [vec![song("a", "A"), song("b", "B"), song("both", "C")], vec![song("d", "D"), song("both", "C")]];
        assert_eq!(pick(&radios, &[song("s", "S")], &[], &[], &[])[0], "both");
    }

    #[test]
    fn seeds_blocked_and_queued_songs_stay_out() {
        let mut video = song("video", "V");
        video.music_video = true;
        let radios = [vec![song("s", "S"), song("no", "N"), song("queued", "Q"), video, song("yes", "Y")]];
        assert_eq!(pick(&radios, &[song("s", "S")], &["no"], &["queued"], &[]), ["yes"]);
    }

    #[test]
    fn other_versions_of_a_song_stay_out() {
        let named = |id: &str, title: &str, artist: &str| Track { title: title.into(), ..song(id, artist) };
        let radios = [vec![named("x", "Midnight City (Official Video)", "M83"), named("y", "Wait", "M83"), named("z", "Wait - Live", "M83"), named("w", "Midnight City", "Cover Band")]];
        let mut got = pick(&radios, &[named("s", "Midnight City", "M83")], &[], &[], &[]);
        got.sort();
        assert_eq!(got, ["w", "y"]);
    }

    #[test]
    fn stations_get_colors_of_their_own() {
        let mut all: Vec<Station> = (0..12).map(|i| Station::new(song(&i.to_string(), "A"), vec![])).collect();
        all[3].colors = Some(0);
        pick_colors(&mut all);
        let used: HashSet<_> = all.iter().take(COLORS as usize).map(|s| s.colors).collect();
        assert_eq!((used.len(), all[3].colors), (COLORS as usize, Some(0)));
    }

    #[test]
    fn songs_played_lately_come_last() {
        let radios = [vec![song("old", "A"), song("b", "B"), song("c", "C")], vec![song("old", "A")]];
        assert_eq!(pick(&radios, &[song("s", "S")], &[], &[], &["old"]).last().unwrap(), "old");
    }

    #[test]
    fn an_artist_doesnt_play_twice_in_a_row() {
        let radios = [vec![song("a1", "A"), song("a2", "A"), song("a3", "A"), song("b1", "B"), song("b2", "B")]];
        let got = pick(&radios, &[song("s", "S")], &[], &[], &[]);
        assert_eq!(got.len(), 5);
        assert!(got.windows(2).all(|w| w[0][..1] != w[1][..1]), "{got:?}");
    }

    #[test]
    fn the_songs_that_set_the_style() {
        let mut s = Station::new(song("a", "A"), vec![song("a", "A"), song("b", "B"), song("b", "B")]);
        assert_eq!((s.name.as_str(), s.history.len()), ("a", 1));
        // The last one can't go.
        assert!(!s.remove_seed("a"));
        assert!(s.add_seed(song("b", "B")));
        assert!(!s.add_seed(song("b", "B")));
        assert!(s.history.is_empty());
        assert_eq!(s.sounds_like(), "A and B");
        assert!(s.remove_seed("a"));
        assert_eq!(s.history[0].id, "a");
        // A blocked song doesn't come back by playing, only by being added.
        s.block("a");
        s.record_play(&song("a", "A"));
        assert!(s.history.is_empty());
        assert!(s.add_seed(song("a", "A")));
        assert!(!s.blocked_ids.contains("a"));
    }

    #[test]
    fn stations_saved_before_still_load() {
        let old = r#"[{"id":"radio:1","name":"X Radio","seeds":[{"id":"a","title":"A","artists":[],"album":null,"duration":null,"thumbs":[],"track_nr":null,"plays":null}]}]"#;
        let list: Vec<Station> = serde_json::from_str(old).unwrap();
        assert_eq!(list[0].seeds[0].id, "a");
    }
}
