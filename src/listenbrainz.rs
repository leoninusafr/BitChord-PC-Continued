//! ListenBrainz scrobbling: "playing_now" when a song starts, and a "single" listen
//! once it has played half its length (or four minutes).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::lastfm::Scrobble;
use crate::vault;

const ROOT: &str = "https://api.listenbrainz.org/1";
const VAULT: &str = "listenbrainz";
const MAX_BATCH: usize = 50;

#[derive(Serialize, Deserialize, Clone)]
struct Session {
    token: String,
    user: String,
}

#[derive(Default)]
struct State {
    session: Option<Session>,
    queue: VecDeque<Scrobble>,
    data_dir: PathBuf,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static FLUSH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub fn init(data_dir: &Path) {
    let session = vault::get(VAULT, data_dir).and_then(|b| serde_json::from_slice(&b).ok());
    let queue = std::fs::read(data_dir.join("listenbrainz_queue.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    *STATE.lock().unwrap() = Some(State {
        session,
        queue,
        data_dir: data_dir.to_path_buf(),
    });
}

pub fn user() -> Option<String> {
    STATE.lock().unwrap().as_ref().and_then(|s| s.session.as_ref()).map(|s| s.user.clone())
}

pub fn sign_out() {
    let mut g = STATE.lock().unwrap();
    if let Some(st) = g.as_mut() {
        vault::delete(VAULT, &st.data_dir);
        st.session = None;
        st.queue.clear();
        let _ = std::fs::remove_file(st.data_dir.join("listenbrainz_queue.json"));
    }
}

pub async fn sign_in(http: &reqwest::Client, token: &str) -> Result<String> {
    let token = token.trim().to_owned();
    if token.is_empty() {
        return Err(anyhow!("Enter a ListenBrainz user token"));
    }
    let resp: Value = http
        .get(format!("{ROOT}/validate-token"))
        .header("Authorization", format!("Token {token}"))
        .send()
        .await
        .context("connecting to ListenBrainz")?
        .error_for_status()
        .context("validating ListenBrainz token")?
        .json()
        .await
        .context("reading ListenBrainz response")?;
    if resp["valid"].as_bool() != Some(true) {
        return Err(anyhow!("Invalid ListenBrainz user token"));
    }
    let user = resp["user_name"].as_str().unwrap_or("ListenBrainz").to_owned();
    let sess = Session { token, user: user.clone() };
    let data_dir = STATE.lock().unwrap().as_ref().map(|s| s.data_dir.clone());
    if let Some(dir) = data_dir
        && let Ok(json) = serde_json::to_string(&sess)
    {
        let _ = vault::set(VAULT, &dir, json.as_bytes());
    }
    if let Some(st) = STATE.lock().unwrap().as_mut() {
        st.session = Some(sess);
    }
    Ok(user)
}

fn track_metadata(s: &Scrobble) -> Value {
    let mut meta = json!({
        "artist_name": s.artist,
        "track_name": s.track,
    });
    if let Some(album) = &s.album {
        meta["release_name"] = json!(album);
    }
    if let Some(secs) = s.duration {
        meta["additional_info"] = json!({ "duration_ms": secs as u64 * 1000 });
    }
    meta
}

pub async fn now_playing(http: &reqwest::Client, s: &Scrobble) {
    let Some(token) = STATE.lock().unwrap().as_ref().and_then(|st| st.session.as_ref()).map(|s| s.token.clone()) else {
        return;
    };
    let body = json!({
        "listen_type": "playing_now",
        "payload": [{
            "track_metadata": track_metadata(s),
        }]
    });
    let _ = http
        .post(format!("{ROOT}/submit-listens"))
        .header("Authorization", format!("Token {token}"))
        .json(&body)
        .send()
        .await;
}

pub async fn scrobble(http: &reqwest::Client, s: Scrobble) {
    {
        let mut g = STATE.lock().unwrap();
        let Some(st) = g.as_mut() else { return };
        if st.session.is_none() {
            return;
        }
        st.queue.push_back(s);
        while st.queue.len() > 200 {
            st.queue.pop_front();
        }
        save_queue(st);
    }
    let _guard = FLUSH.lock().await;
    loop {
        let (token, batch) = {
            let g = STATE.lock().unwrap();
            let Some(st) = g.as_ref() else { return };
            let Some(sess) = &st.session else { return };
            if st.queue.is_empty() {
                return;
            }
            let batch: Vec<Scrobble> = st.queue.iter().take(MAX_BATCH).cloned().collect();
            (sess.token.clone(), batch)
        };
        let payload: Vec<Value> = batch
            .iter()
            .map(|item| {
                json!({
                    "listened_at": item.timestamp,
                    "track_metadata": track_metadata(item),
                })
            })
            .collect();
        let body = json!({
            "listen_type": "import",
            "payload": payload,
        });
        match http
            .post(format!("{ROOT}/submit-listens"))
            .header("Authorization", format!("Token {token}"))
            .json(&body)
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                let mut g = STATE.lock().unwrap();
                if let Some(st) = g.as_mut() {
                    for _ in 0..batch.len().min(st.queue.len()) {
                        st.queue.pop_front();
                    }
                    save_queue(st);
                }
            }
            Ok(resp) => {
                log::warn!("listenbrainz: submit failed ({})", resp.status());
                return;
            }
            Err(e) => {
                log::warn!("listenbrainz: submit failed: {e:#}");
                return;
            }
        }
    }
}

fn save_queue(st: &State) {
    let path = st.data_dir.join("listenbrainz_queue.json");
    if st.queue.is_empty() {
        let _ = std::fs::remove_file(path);
    } else if let Ok(bytes) = serde_json::to_vec(&st.queue) {
        let _ = std::fs::write(path, bytes);
    }
}
