//! The "Listen again" row on Home: mostly playlists, mixes and albums to go back to, with a
//! song now and then. Not the sidebar over again: the playlists you're in the middle of
//! stay out, and the rest come in another order each day.

use std::collections::HashSet;

use crate::model::{Card, Target, Track};

/// Your own playlists, and songs, shown at a time.
const PLAYLISTS: usize = 10;
const SONGS: usize = 8;
/// The latest likes and plays need no reminder.
const FRESH_LIKES: usize = 20;
const FRESH_PLAYS: usize = 40;

/// Liked Music and the episodes list, which the sidebar leaves out too.
fn built_in(c: &Card) -> bool {
    matches!(&c.target, Target::Playlist(id) if matches!(id.trim_start_matches("VL"), "LM" | "SE"))
}

/// YouTube Music's row until the rest is here.
pub fn suggested(cards: &[Card]) -> Vec<Card> {
    cards.iter().filter(|c| !built_in(c)).cloned().collect()
}

/// The whole row. `playlists` are your own and `used` the ids of the ones played, `liked`
/// and `history` songs, each the latest first. `day` picks others each day, and the same
/// ones all day.
pub fn row(cards: &[Card], playlists: &[Card], used: &[String], liked: &[Track], history: &[Track], day: u64) -> Vec<Card> {
    let id = |c: &Card| if let Target::Playlist(id) = &c.target { id.clone() } else { c.title.clone() };
    let mut own: Vec<&Card> = playlists.iter().filter(|c| !built_in(c)).collect();
    // The ones on right now, but never most of a small library.
    let skip = (own.len() / 3).min(3);
    let current: HashSet<&String> = used.iter().filter(|u| own.iter().any(|c| id(c) == **u)).take(skip).collect();
    own.retain(|c| !current.contains(&id(c)));
    own.sort_by_cached_key(|c| shuffled(&id(c), day));

    let (songs, lists): (Vec<Card>, Vec<Card>) = suggested(cards).into_iter().partition(|c| matches!(c.target, Target::Song(_)));
    let lists = lists.into_iter().filter(|c| !current.contains(&id(c)));
    let lists = alternate(own.into_iter().take(PLAYLISTS).cloned(), lists, 1);

    let fresh: HashSet<&str> = history.iter().take(FRESH_PLAYS).map(|t| t.id.as_str()).collect();
    let songs = songs.into_iter().filter(|c| !matches!(&c.target, Target::Song(t) if fresh.contains(t.id.as_str())));
    let heard: HashSet<&str> = history.iter().map(|t| t.id.as_str()).collect();
    let mut old: Vec<&Track> = liked.iter().skip(FRESH_LIKES.min(liked.len() / 2)).filter(|t| !heard.contains(t.id.as_str())).collect();
    old.sort_by_cached_key(|t| shuffled(&t.id, day));
    let mut artists = HashSet::new();
    let old = old.into_iter().filter(|t| artists.insert(t.artist_line())).map(card);
    let songs = alternate(old.take(SONGS), songs, 1).into_iter().take(SONGS);

    alternate(lists.into_iter(), songs, 3)
}

/// `n` of `a`, then one of `b`, and so on until both are through; nothing twice.
fn alternate(a: impl Iterator<Item = Card>, b: impl Iterator<Item = Card>, n: usize) -> Vec<Card> {
    let (mut a, mut b) = (a.peekable(), b.peekable());
    let mut out: Vec<Card> = Vec::new();
    while a.peek().is_some() || b.peek().is_some() {
        for c in a.by_ref().take(n).chain(b.by_ref().take(1)).collect::<Vec<_>>() {
            if !out.iter().any(|o| o.target == c.target) {
                out.push(c);
            }
        }
    }
    out
}

fn card(t: &Track) -> Card {
    Card { title: t.title.clone(), subtitle: t.artist_line(), thumbs: t.thumbs.clone(), target: Target::Song(t.clone()), round: false, links: t.artists.clone() }
}

/// FNV-1a with a final mix, so a new day reorders everything.
fn shuffled(id: &str, day: u64) -> u64 {
    let h = id.bytes().fold(0xcbf2_9ce4_8422_2325 ^ day.wrapping_mul(0x9e37_79b9_7f4a_7c15), |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
    (h ^ (h >> 32)).wrapping_mul(0xd6e8_feb8_6659_fd93)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Link;

    fn song(id: &str, artist: &str) -> Track {
        Track { id: id.into(), title: id.into(), artists: vec![Link { name: artist.into(), id: None }], album: None, duration: None, thumbs: vec![], track_nr: None, plays: None, music_video: false }
    }

    fn playlist(id: &str) -> Card {
        Card { title: id.into(), subtitle: String::new(), thumbs: vec![], target: Target::Playlist(id.into()), round: false, links: vec![] }
    }

    fn own(n: usize) -> Vec<Card> {
        (0..n).map(|i| playlist(&format!("p{i}"))).collect()
    }

    fn titles(cards: &[Card]) -> Vec<&str> {
        cards.iter().map(|c| c.title.as_str()).collect()
    }

    fn likes(n: usize) -> Vec<Track> {
        (0..n).map(|i| song(&format!("s{i}"), &format!("a{i}"))).collect()
    }

    #[test]
    fn mostly_playlists_without_the_ones_on_now() {
        let used: Vec<String> = ["gone", "p4", "p1", "p7", "p2"].map(String::from).into();
        let mut library = own(9);
        library.push(playlist("LM"));
        let got = row(&[playlist("mix"), playlist("p4"), playlist("LM")], &library, &used, &likes(100), &[], 1);
        let got = titles(&got);
        for out in ["p4", "p1", "p7", "LM"] {
            assert!(!got.contains(&out), "{out}");
        }
        for here in ["p0", "p2", "p8", "mix"] {
            assert!(got.contains(&here), "{here}");
        }
        assert!(got[..3].iter().all(|t| !t.starts_with('s')) && got[3].starts_with('s'), "{got:?}");
        assert_eq!(got.iter().filter(|t| t.starts_with('s')).count(), SONGS);
    }

    #[test]
    fn a_small_library_still_shows() {
        let used: Vec<String> = ["p0", "p1", "p2", "p3", "p4"].map(String::from).into();
        assert_eq!(row(&[], &own(5), &used, &[], &[], 3).len(), 4);
        assert_eq!(row(&[], &own(1), &used, &[], &[], 3).len(), 1);
    }

    #[test]
    fn songs_not_heard_lately() {
        let liked = likes(100);
        let got = row(&[card(&song("s30", "A")), card(&song("then", "B"))], &[], &[], &liked, &liked[30..60], 1);
        assert!(titles(&got).contains(&"then"));
        for c in got.iter().filter(|c| c.title != "then") {
            let i: usize = c.title[1..].parse().unwrap();
            assert!(i >= FRESH_LIKES && !(30..60).contains(&i), "{i}");
        }
    }

    #[test]
    fn the_same_all_day_and_new_the_next() {
        let on = |day| row(&[], &own(12), &[], &likes(200), &[], day);
        assert_eq!(on(5), on(5));
        assert_ne!(titles(&on(5)), titles(&on(6)));
    }

    #[test]
    fn one_song_per_artist() {
        let liked: Vec<Track> = (0..60).map(|i| song(&format!("s{i}"), "Same")).collect();
        assert_eq!(row(&[], &[], &[], &liked, &[], 1).len(), 1);
    }
}
