//! The order a playlist is shown and played in. Only here: the playlist itself stays as
//! it is.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::lists::LIKED_MUSIC;
use crate::model::Track;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sort {
    #[default]
    Playlist,
    /// The other way round. New songs join a playlist at its end, and Liked Music at its top.
    Reversed,
    Title,
    Artist,
    Album,
    Length,
}

impl Sort {
    pub const ALL: [Sort; 6] = [Sort::Playlist, Sort::Reversed, Sort::Title, Sort::Artist, Sort::Album, Sort::Length];

    /// What it's called in the playlist `id`.
    pub fn label(self, id: &str) -> &'static str {
        match self {
            Sort::Playlist if id == LIKED_MUSIC => "Recently liked",
            Sort::Playlist => "Playlist order",
            Sort::Reversed if id == LIKED_MUSIC => "Oldest first",
            Sort::Reversed => "Recently added",
            Sort::Title => "Title",
            Sort::Artist => "Artist",
            Sort::Album => "Album",
            Sort::Length => "Length",
        }
    }

    /// Where each song shown is in `tracks`.
    pub fn order(self, tracks: &[Track]) -> Vec<usize> {
        let mut at: Vec<usize> = (0..tracks.len()).collect();
        let artist = |t: &Track| t.artists.first().map(|a| plain(&a.name)).unwrap_or_default();
        match self {
            Sort::Playlist => {}
            Sort::Reversed => at.reverse(),
            Sort::Title => at.sort_by_cached_key(|&i| (plain(&tracks[i].title), artist(&tracks[i]))),
            Sort::Artist => at.sort_by_cached_key(|&i| (artist(&tracks[i]), plain(&tracks[i].title))),
            // Those without one come last.
            Sort::Album => at.sort_by_cached_key(|&i| {
                let t = &tracks[i];
                let album = t.album.as_ref().map(|a| plain(&a.name)).filter(|a| !a.is_empty());
                (album.is_none(), album, t.track_nr, plain(&t.title))
            }),
            Sort::Length => at.sort_by_key(|&i| tracks[i].duration.unwrap_or(u32::MAX)),
        }
        at
    }

    pub fn arrange(self, tracks: Vec<Track>) -> Vec<Track> {
        if self == Sort::Playlist {
            return tracks;
        }
        self.order(&tracks).into_iter().map(|i| tracks[i].clone()).collect()
    }

    /// A playlist's next songs (`new`) join the ones still to be played.
    pub fn join(self, coming: Vec<Track>, new: Vec<Track>) -> Vec<Track> {
        match self {
            Sort::Playlist => coming.into_iter().chain(new).collect(),
            Sort::Reversed => new.into_iter().rev().chain(coming).collect(),
            _ => self.arrange(coming.into_iter().chain(new).collect()),
        }
    }
}

/// The order chosen for each playlist; none for the ones left as they are.
pub type Sorts = HashMap<String, Sort>;

/// For comparing: "(I Can't) Émile" as "i can't) emile".
fn plain(s: &str) -> String {
    let lower = s.to_lowercase();
    let cut = lower.trim_start_matches(|c: char| !c.is_alphanumeric());
    let mut out = String::with_capacity(lower.len());
    for c in if cut.is_empty() { &lower } else { cut }.chars() {
        match c {
            'à'..='å' => out.push('a'),
            'è'..='ë' => out.push('e'),
            'ì'..='ï' => out.push('i'),
            'ò'..='ö' | 'ø' => out.push('o'),
            'ù'..='ü' => out.push('u'),
            'ç' => out.push('c'),
            'ñ' => out.push('n'),
            'ß' => out.push_str("ss"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Link;

    fn song(title: &str, artist: &str, album: Option<&str>, duration: Option<u32>) -> Track {
        let link = |name: &str| Link { name: name.into(), id: None };
        Track { id: title.into(), title: title.into(), artists: vec![link(artist)], album: album.map(link), duration, thumbs: vec![], track_nr: None, plays: None, music_video: false }
    }

    fn titles(tracks: &[Track]) -> Vec<&str> {
        tracks.iter().map(|t| t.title.as_str()).collect()
    }

    #[test]
    fn each_order() {
        let list = vec![song("Zebra", "Ärzte", Some("B"), Some(200)), song("(apple)", "Zed", None, None), song("Émile", "abba", Some("A"), Some(100))];
        assert_eq!(titles(&Sort::Playlist.arrange(list.clone())), ["Zebra", "(apple)", "Émile"]);
        assert_eq!(titles(&Sort::Reversed.arrange(list.clone())), ["Émile", "(apple)", "Zebra"]);
        assert_eq!(titles(&Sort::Title.arrange(list.clone())), ["(apple)", "Émile", "Zebra"]);
        assert_eq!(titles(&Sort::Artist.arrange(list.clone())), ["Émile", "Zebra", "(apple)"]);
        assert_eq!(titles(&Sort::Album.arrange(list.clone())), ["Émile", "Zebra", "(apple)"]);
        assert_eq!(titles(&Sort::Length.arrange(list)), ["Émile", "Zebra", "(apple)"]);
    }

    #[test]
    fn songs_still_coming_in_join_in_order() {
        let list = |t: &[&str]| t.iter().map(|t| song(t, "x", None, None)).collect::<Vec<_>>();
        assert_eq!(titles(&Sort::Title.join(list(&["b", "d"]), list(&["c", "a"]))), ["a", "b", "c", "d"]);
        // Shown the other way round, the playlist's next songs come before the ones there.
        assert_eq!(titles(&Sort::Reversed.join(list(&["2", "1"]), list(&["3", "4"]))), ["4", "3", "2", "1"]);
        assert_eq!(titles(&Sort::Playlist.join(list(&["1"]), list(&["2"]))), ["1", "2"]);
    }
}
