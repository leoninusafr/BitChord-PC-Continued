//! Direct InnerTube `/player` call using the visionOS client.
//!
//! As of Oct 2026 this client returns plain (unciphered) stream URLs that need neither
//! signature deobfuscation nor a PO token, and googlevideo serves every byte range for
//! them; the web clients' streams need a PO token or get cut off after 1 MiB, so this
//! is the path for everyone except signed-in Premium accounts (see `webmusic.rs`).
//! Mirrors yt-dlp's `visionos` client definition; update together if YouTube changes it.

use serde_json::{Value, json};

pub const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";

pub struct Stream {
    pub url: String,
    pub size: u64,
    pub duration_ms: u64,
    /// dB above YouTube's -14 LUFS loudness target (positive = louder).
    pub loudness_db: Option<f32>,
    /// Opus in WebM; otherwise AAC in MP4.
    pub opus: bool,
}

/// A format's loudness relative to YouTube's target, falling back to the track-level
/// figure in `playerConfig.audioConfig`.
pub fn loudness(resp: &Value, format: &Value) -> Option<f32> {
    format["loudnessDb"]
        .as_f64()
        .or_else(|| resp["playerConfig"]["audioConfig"]["loudnessDb"].as_f64())
        .or_else(|| resp["playerConfig"]["audioConfig"]["perceptualLoudnessDb"].as_f64())
        .map(|v| v as f32)
        .or_else(|| {
            let a = &resp["playerConfig"]["audioConfig"];
            let track = a["trackAbsoluteLoudnessLkfs"].as_f64()?;
            Some((track - a["loudnessTargetLkfs"].as_f64().unwrap_or(-14.0)) as f32)
        })
}

/// The Android VR client's queue for an album's playlist (`OLAK5uy_…`). Unlike the web
/// clients, which list a track's music video when it has one, it lists the album's songs.
/// Needs no sign-in or PO token. Mirrors Morphe's "Play albums songs" patch
/// (github.com/MorpheApp/morphe-patches, `PlaylistRequest.java`); update together.
pub async fn album_queue(http: &reqwest::Client, playlist_id: &str) -> anyhow::Result<Value> {
    const VERSION: &str = "1.73.21";
    let body = json!({
        "context": {"client": {
            "clientName": "ANDROID_VR",
            "clientVersion": VERSION,
            "deviceMake": "Pico",
            "deviceModel": "A8110",
            "osName": "Android",
            "osVersion": "10",
            "androidSdkVersion": 29,
            // English, so the playlist's title says "Album - …".
            "hl": "en",
            "gl": "US",
        }},
        "playlistId": playlist_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
    });
    Ok(http
        .post("https://youtubei.googleapis.com/youtubei/v1/next?prettyPrint=false")
        .header("User-Agent", format!("com.google.android.apps.youtube.vr.pico/{VERSION} (Linux; U; Android 10; A8110 Build/QKQ1) gzip"))
        .header("X-YouTube-Client-Name", "28")
        .header("X-YouTube-Client-Version", VERSION)
        .timeout(std::time::Duration::from_secs(8))
        .json(&body)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?)
}

/// Whether YouTube says a song was made with AI ("How this was made"), or its own credits
/// do ("Composer: GenerativeAI"). Asks for just those two parts, about a kilobyte.
pub async fn made_with_ai(http: &reqwest::Client, video_id: &str) -> anyhow::Result<bool> {
    const VERSION: &str = "2.20261214.01.00";
    const FIELDS: &str = "contents(twoColumnWatchNextResults(results(results(contents(videoSecondaryInfoRenderer(attributedDescription(content))))))),engagementPanels(engagementPanelSectionListRenderer(content(structuredDescriptionContentRenderer(items(howThisWasMadeSectionViewModel(bodyHeader(content)))))))";
    let body = json!({
        "context": {"client": {"clientName": "WEB", "clientVersion": VERSION, "hl": "en", "gl": "US"}},
        "videoId": video_id,
    });
    let resp: Value = http
        .post("https://www.youtube.com/youtubei/v1/next")
        .query(&[("prettyPrint", "false"), ("fields", FIELDS)])
        .header("User-Agent", crate::webmusic::UA)
        .header("X-YouTube-Client-Name", "1")
        .header("X-YouTube-Client-Version", VERSION)
        .header("Origin", "https://www.youtube.com")
        .timeout(std::time::Duration::from_secs(8))
        .json(&body)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    // Without its details, nothing is known about the song.
    says_ai(&resp).ok_or_else(|| anyhow::anyhow!("no details for {video_id}"))
}

fn says_ai(resp: &Value) -> Option<bool> {
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let rows = list(&resp["contents"]["twoColumnWatchNextResults"]["results"]["results"]["contents"]);
    if !rows.iter().any(|r| r["videoSecondaryInfoRenderer"].is_object()) {
        return None;
    }
    let labelled = list(&resp["engagementPanels"])
        .iter()
        .flat_map(|p| list(&p["engagementPanelSectionListRenderer"]["content"]["structuredDescriptionContentRenderer"]["items"]))
        .filter_map(|i| i["howThisWasMadeSectionViewModel"]["bodyHeader"]["content"].as_str().map(str::to_lowercase))
        .any(|h| h.contains("with ai") || h.contains("synthetic"));
    let credited = rows.iter().filter_map(|r| r["videoSecondaryInfoRenderer"]["attributedDescription"]["content"].as_str()).any(owns_up);
    Some(labelled || credited)
}

/// A description that says outright that the music is AI's, and not that it isn't.
fn owns_up(text: &str) -> bool {
    const SAYS: &[&str] = &["generativeai", "generative ai", "suno ai", "udio ai", "with suno", "with udio", "made with ai", "created with ai", "ai generated music", "ai-generated music"];
    text.to_lowercase().lines().map(|l| format!(" {l}")).any(|l| SAYS.iter().any(|s| l.contains(s)) && ![" not ", " no ", " without ", "n't "].iter().any(|n| l.contains(n)))
}

/// `opus`: Opus (itag 251, about 130-160 kbps) when the song has it, else AAC.
pub async fn audio_stream(http: &reqwest::Client, video_id: &str, visitor_data: &str, opus: bool) -> anyhow::Result<Stream> {
    let body = json!({
        "context": {"client": {
            "clientName": "VISIONOS",
            "clientVersion": "1.02",
            "deviceMake": "Apple",
            "deviceModel": "RealityDevice17,1",
            "userAgent": UA,
            "osName": "visionOS",
            "osVersion": "26.5.23O471",
            "hl": "en",
            "gl": "US",
            "visitorData": visitor_data,
        }},
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
    });
    let resp: Value = http
        .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
        .header("User-Agent", UA)
        .header("X-YouTube-Client-Name", "101")
        .header("X-YouTube-Client-Version", "1.02")
        .header("X-Goog-Visitor-Id", visitor_data)
        .header("Origin", "https://www.youtube.com")
        .timeout(std::time::Duration::from_secs(8))
        .json(&body)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let status = &resp["playabilityStatus"];
    if status["status"] != "OK" {
        anyhow::bail!(
            "{}: {}",
            status["status"].as_str().unwrap_or("UNPLAYABLE"),
            status["reason"].as_str().unwrap_or("no reason given")
        );
    }
    // Opus in WebM (251) when asked for; AAC-LC in MP4 (140), HE-AAC (139) as fallbacks.
    let formats = resp["streamingData"]["adaptiveFormats"].as_array().map(Vec::as_slice).unwrap_or_default();
    let itags: &[u64] = if opus { &[251, 140, 139] } else { &[140, 139] };
    itags
        .iter()
        .find_map(|itag| {
            let f = formats.iter().find(|f| f["itag"] == *itag)?;
            log::info!("visionOS: {video_id} itag {itag} ({} kbps)", f["averageBitrate"].as_u64().or(f["bitrate"].as_u64()).unwrap_or(0) / 1000);
            Some(Stream {
                url: f["url"].as_str()?.to_owned(),
                size: f["contentLength"].as_str()?.parse().ok()?,
                duration_ms: f["approxDurationMs"].as_str().and_then(|d| d.parse().ok()).unwrap_or(0),
                loudness_db: loudness(&resp, f),
                opus: *itag == 251,
            })
        })
        .ok_or_else(|| anyhow::anyhow!("no audio stream in visionOS player response"))
}

#[cfg(test)]
mod ai_tests {
    use super::*;

    fn page(header: Option<&str>, description: &str) -> Value {
        json!({
            "contents": {"twoColumnWatchNextResults": {"results": {"results": {"contents": [{}, {"videoSecondaryInfoRenderer": {"attributedDescription": {"content": description}}}]}}}},
            "engagementPanels": [{}, {"engagementPanelSectionListRenderer": {"content": {"structuredDescriptionContentRenderer": {"items": [{}, {"howThisWasMadeSectionViewModel": {"bodyHeader": {"content": header}}}]}}}}],
        })
    }

    #[test]
    fn a_song_says_it_was_made_with_ai() {
        assert_eq!(says_ai(&page(Some("Made with AI"), "")), Some(true));
        assert_eq!(says_ai(&page(None, "Provided to YouTube by X\n\nComposer: GenerativeAI")), Some(true));
        assert_eq!(says_ai(&page(None, "Provided to YouTube by X\n\nComposer: Max Martin")), Some(false));
        assert_eq!(says_ai(&page(Some("Captured with a camera"), "This was not made with AI.")), Some(false));
        assert_eq!(says_ai(&json!({})), None);
    }

    #[tokio::test]
    #[ignore = "asks YouTube"]
    async fn live_labels() {
        for (id, ai) in [("J5Xs9jeTALs", true), ("eQJ9IWoclhk", true), ("izrUfSWD4lA", true), ("J7p4bzqLvCw", false), ("tgaYtpHThIQ", false), ("Ay8dOcNHA30", false), ("g1RJv-27i6Q", false), ("B9ZW_dDJZBI", false)] {
            assert_eq!(made_with_ai(&crate::proxy::http(), id).await.unwrap(), ai, "{id}");
        }
    }
}
