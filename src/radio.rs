//! Saved Vibe Radios: persistent seed-anchored dynamic radios with rolling history
//! and co-occurrence scoring across multiple seed radios.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::model::{Thumb, Track};

pub const MAX_HISTORY: usize = 80;
const FILE_NAME: &str = "saved_radios.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedRadio {
    pub id: String,
    pub name: String,
    pub seeds: Vec<Track>,
    #[serde(default)]
    pub history: Vec<Track>,
    #[serde(default)]
    pub blocked_ids: HashSet<String>,
    #[serde(default)]
    pub thumbs: Vec<Thumb>,
    #[serde(default)]
    pub updated_at: u64,
}

impl SavedRadio {
    pub fn new(seed: Track, history: Vec<Track>) -> Self {
        let now = unix_now();
        let mut seen = HashSet::new();
        seen.insert(seed.id.clone());
        let mut hist = Vec::new();
        for t in history {
            if seen.insert(t.id.clone()) {
                hist.push(t);
                if hist.len() >= MAX_HISTORY {
                    break;
                }
            }
        }
        Self {
            id: format!("radio:{now}"),
            name: format!("{} Radio", seed.title),
            thumbs: seed.thumbs.clone(),
            seeds: vec![seed],
            history: hist,
            blocked_ids: HashSet::new(),
            updated_at: now,
        }
    }

    pub fn is_seed(&self, track_id: &str) -> bool {
        self.seeds.iter().any(|t| t.id == track_id)
    }

    /// Toggle whether `track` is a pinned Vibe Anchor (`true` = now a seed).
    /// Keeps at least 1 seed so the radio can never become empty.
    pub fn toggle_seed(&mut self, track: Track) -> bool {
        if let Some(pos) = self.seeds.iter().position(|t| t.id == track.id) {
            if self.seeds.len() <= 1 {
                return true;
            }
            let removed = self.seeds.remove(pos);
            self.record_play(&removed);
            self.updated_at = unix_now();
            false
        } else {
            self.history.retain(|t| t.id != track.id);
            self.blocked_ids.remove(&track.id);
            if self.thumbs.is_empty() {
                self.thumbs = track.thumbs.clone();
            }
            self.seeds.push(track);
            self.updated_at = unix_now();
            true
        }
    }

    /// Record a played track into the rolling history (capped at `MAX_HISTORY`).
    pub fn record_play(&mut self, track: &Track) {
        if self.is_seed(&track.id) || self.blocked_ids.contains(&track.id) {
            return;
        }
        self.history.retain(|t| t.id != track.id);
        self.history.insert(0, track.clone());
        if self.history.len() > MAX_HISTORY {
            self.history.truncate(MAX_HISTORY);
        }
        self.updated_at = unix_now();
    }

    pub fn block_track(&mut self, track_id: &str) {
        if self.seeds.len() > 1 {
            self.seeds.retain(|t| t.id != track_id);
        }
        self.history.retain(|t| t.id != track_id);
        self.blocked_ids.insert(track_id.to_owned());
        self.updated_at = unix_now();
    }
}

pub fn load_all(data_dir: &Path) -> Vec<SavedRadio> {
    let path = data_dir.join(FILE_NAME);
    let mut list: Vec<SavedRadio> = std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    list
}

pub fn save_all(data_dir: &Path, radios: &[SavedRadio]) {
    let path = data_dir.join(FILE_NAME);
    if let Ok(json) = serde_json::to_string_pretty(radios) {
        let _ = std::fs::write(path, json);
    }
}

/// Score and merge candidate tracks from multiple seed radios using co-occurrence
/// (tracks appearing across multiple seed radios score highest, capturing the shared vibe).
pub fn score_vibe_candidates(
    seed_lists: Vec<Vec<Track>>,
    seeds: &[Track],
    blocked: &HashSet<String>,
    exclude: &HashSet<String>,
) -> Vec<Track> {
    let seed_ids: HashSet<&str> = seeds.iter().map(|t| t.id.as_str()).collect();
    let seed_artists: HashSet<String> = seeds
        .iter()
        .flat_map(|t| t.artists.iter().map(|a| a.name.to_lowercase()))
        .collect();

    let mut scores: HashMap<String, (i32, Track)> = HashMap::new();
    for list in seed_lists {
        let mut seen_in_this_seed = HashSet::new();
        for (pos, track) in list.into_iter().enumerate() {
            if track.music_video
                || seed_ids.contains(track.id.as_str())
                || blocked.contains(&track.id)
                || exclude.contains(&track.id)
                || !seen_in_this_seed.insert(track.id.clone())
            {
                continue;
            }
            let pos_bonus = 50i32.saturating_sub(pos as i32);
            let artist_bonus = if track
                .artists
                .iter()
                .any(|a| seed_artists.contains(&a.name.to_lowercase()))
            {
                25
            } else {
                0
            };
            scores
                .entry(track.id.clone())
                .and_modify(|(sc, _)| *sc += 100 + pos_bonus / 2)
                .or_insert((100 + pos_bonus + artist_bonus, track));
        }
    }

    let mut ranked: Vec<(i32, Track)> = scores.into_values().collect();
    // Deterministic-free light jitter inside score tiers so replays stay fresh.
    let jitter_seed = unix_now();
    ranked.sort_by(|(sa, ta), (sb, tb)| {
        let ja = sa + ((ta.id.bytes().fold(jitter_seed, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u64)) % 17) as i32);
        let jb = sb + ((tb.id.bytes().fold(jitter_seed, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u64)) % 17) as i32);
        jb.cmp(&ja)
    });
    ranked.into_iter().map(|(_, t)| t).collect()
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
