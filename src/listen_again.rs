//! The "Listen again" row on Home: songs you like but haven't played in a while, between
//! what YouTube Music suggests there. Your own playlists stay out: the sidebar has those.

use std::collections::HashSet;

use crate::model::{Card, Target, Track};

/// Liked songs brought back at a time.
const FORGOTTEN: usize = 12;
/// The latest likes and plays aren't forgotten yet.
const FRESH_LIKES: usize = 20;
const FRESH_PLAYS: usize = 40;

/// YouTube Music's row without your own playlists and what you've only just heard.
pub fn suggested(cards: &[Card], playlists: &[Card], history: &[Track]) -> Vec<Card> {
    let own: HashSet<&str> = playlists.iter().filter_map(|c| if let Target::Playlist(id) = &c.target { Some(id.as_str()) } else { None }).collect();
    let fresh: HashSet<&str> = history.iter().take(FRESH_PLAYS).map(|t| t.id.as_str()).collect();
    cards
        .iter()
        .filter(|c| match &c.target {
            Target::Playlist(id) => id != "LM" && !own.contains(id.as_str()),
            Target::Song(t) => !fresh.contains(t.id.as_str()),
            _ => true,
        })
        .cloned()
        .collect()
}

/// The whole row. `liked` and `history` start with the latest; `day` picks other songs
/// each day, and the same ones all day.
pub fn row(cards: &[Card], playlists: &[Card], liked: &[Track], history: &[Track], day: u64) -> Vec<Card> {
    let heard: HashSet<&str> = history.iter().map(|t| t.id.as_str()).collect();
    let mut old: Vec<&Track> = liked.iter().skip(FRESH_LIKES.min(liked.len() / 2)).filter(|t| !heard.contains(t.id.as_str())).collect();
    old.sort_by_cached_key(|t| shuffled(&t.id, day));
    let mut artists = HashSet::new();
    let mut old = old.into_iter().filter(|t| artists.insert(t.artist_line())).take(FORGOTTEN).map(card).peekable();
    let mut rest = suggested(cards, playlists, history).into_iter().peekable();
    let mut out: Vec<Card> = Vec::new();
    while old.peek().is_some() || rest.peek().is_some() {
        for c in old.by_ref().take(2).chain(rest.by_ref().take(1)).collect::<Vec<_>>() {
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

    fn titles(cards: &[Card]) -> Vec<&str> {
        cards.iter().map(|c| c.title.as_str()).collect()
    }

    fn likes(n: usize) -> Vec<Track> {
        (0..n).map(|i| song(&format!("s{i}"), &format!("a{i}"))).collect()
    }

    #[test]
    fn own_playlists_and_songs_just_heard_stay_out() {
        let cards = [playlist("mine"), playlist("LM"), playlist("mix"), card(&song("now", "A")), card(&song("then", "B"))];
        assert_eq!(titles(&suggested(&cards, &[playlist("mine")], &[song("now", "A")])), ["mix", "then"]);
    }

    #[test]
    fn brings_back_likes_not_heard_lately() {
        let liked = likes(100);
        let got = row(&[playlist("mix")], &[], &liked, &liked[30..60], 1);
        assert_eq!(got.len(), FORGOTTEN + 1);
        for c in got.iter().filter(|c| c.title != "mix") {
            let i: usize = c.title[1..].parse().unwrap();
            assert!(i >= FRESH_LIKES && !(30..60).contains(&i), "{i}");
        }
        assert_eq!(got[2].title, "mix");
    }

    #[test]
    fn the_same_all_day_and_new_the_next() {
        let liked = likes(200);
        assert_eq!(row(&[], &[], &liked, &[], 5), row(&[], &[], &liked, &[], 5));
        assert_ne!(titles(&row(&[], &[], &liked, &[], 5)), titles(&row(&[], &[], &liked, &[], 6)));
    }

    #[test]
    fn one_song_per_artist() {
        let liked: Vec<Track> = (0..60).map(|i| song(&format!("s{i}"), "Same")).collect();
        assert_eq!(row(&[], &[], &liked, &[], 1).len(), 1);
    }
}
