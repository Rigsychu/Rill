//! Public video page recognition and yt-dlp format selection. No network I/O.

use anyhow::{Context, Result, ensure};
use serde_json::Value;
use url::Url;

const MAX_HEIGHT: u32 = 16_384;

/// Recognize individual video pages. Availability is checked by the extractor.
pub fn supported(url: &str) -> bool {
    let Some(url) = page(url) else { return false };
    video_page(&url)
}

fn page(url: &str) -> Option<Url> {
    // URL parsing can repair missing slashes and discard empty credentials.
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        || authority.is_empty()
        || !authority.is_ascii()
        || authority.contains(['@', '%'])
        || url.contains('\\')
        || url.chars().any(char::is_control)
    {
        return None;
    }
    Url::parse(url).ok().filter(|url| url.port().is_none())
}

fn video_page(url: &Url) -> bool {
    let path = url.path().strip_suffix('/').unwrap_or(url.path());
    let parts: Vec<_> = path.split('/').skip(1).collect();
    match url.host_str().unwrap_or_default() {
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" => {
            match parts.as_slice() {
                ["watch"] => {
                    let mut ids = url.query_pairs().filter(|(key, _)| key == "v");
                    ids.next().is_some_and(|(_, id)| youtube_id(&id)) && ids.next().is_none()
                }
                ["shorts" | "live" | "embed", id] => youtube_id(id),
                _ => false,
            }
        }
        "youtube-nocookie.com" | "www.youtube-nocookie.com" => {
            matches!(parts.as_slice(), ["embed", id] if youtube_id(id))
        }
        "youtu.be" | "www.youtu.be" => matches!(parts.as_slice(), [id] if youtube_id(id)),
        "twitter.com" | "www.twitter.com" | "mobile.twitter.com" | "m.twitter.com" | "x.com"
        | "www.x.com" | "mobile.x.com" | "m.x.com" => status_page(&parts),
        _ => false,
    }
}

pub(crate) fn youtube_id(id: &str) -> bool {
    id.len() == 11
        && !matches!(id, "videoseries" | "live_stream")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// Playlist discovery must be explicit. A watch URL can still be queued as
/// an individual video. Pass only the validated list ID to the extractor.
pub fn playlist_url(url: &str) -> Option<String> {
    let url = page(url)?;
    let path = url.path().strip_suffix('/').unwrap_or(url.path());
    let valid = match url.host_str()? {
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" => {
            matches!(path, "/playlist" | "/watch" | "/embed/videoseries") || video_page(&url)
        }
        "youtube-nocookie.com" | "www.youtube-nocookie.com" => {
            path == "/embed/videoseries" || video_page(&url)
        }
        "youtu.be" | "www.youtu.be" => video_page(&url),
        _ => false,
    };
    if !valid {
        return None;
    }
    let mut lists = url.query_pairs().filter(|(name, _)| name == "list");
    let (_, id) = lists.next()?;
    (lists.next().is_none()
        && (2..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')))
    .then(|| format!("https://www.youtube.com/playlist?list={id}"))
}

fn status_page(parts: &[&str]) -> bool {
    fn positive_id(s: &str) -> bool {
        s.bytes().all(|b| b.is_ascii_digit()) && s.parse::<u64>().is_ok_and(|n| n > 0)
    }

    let status = match parts {
        [status @ .., "video" | "photo", index] if positive_id(index) => status,
        _ => parts,
    };
    match status {
        ["i", "web", "status", id] | ["statuses", id] => positive_id(id),
        [user, "status", id] => {
            !user.is_empty()
                && user.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                && positive_id(id)
        }
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quality {
    Best,
    Height(u32),
    Audio,
    Gif,
}

pub fn parse_quality(s: &str) -> Result<Quality> {
    match s {
        "best" => Ok(Quality::Best),
        "audio" => Ok(Quality::Audio),
        "gif" => Ok(Quality::Gif),
        _ => {
            let height = s
                .strip_prefix("height:")
                .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|n| n.parse::<u32>().ok())
                .filter(|n| (1..=MAX_HEIGHT).contains(n))
                .context("Expected best, audio, gif or a video height from 1 to 16384")?;
            Ok(Quality::Height(height))
        }
    }
}

impl Quality {
    /// One yt-dlp -f argument. Rank separate and combined video together before
    /// falling back to combined streams, then silent clips with no audio track.
    pub fn selector(self) -> String {
        let (video, cap) = match self {
            Self::Audio => return "bestaudio[ext=m4a]/bestaudio/best".into(),
            // Some silent Twitter clips have no dimensions. Prefer known sizes.
            Self::Gif => {
                return "bestvideo*[height<=720]/bestvideo*[height<=?720]/worstvideo*[height>720]"
                    .into();
            }
            // yt-dlp already favors MP4 on ties. A global [ext=mp4] preference
            // could make a low-resolution MP4 win over a higher-resolution WebM.
            Self::Best => ("bestvideo*".to_owned(), String::new()),
            Self::Height(h) => {
                let cap = format!("[height<={h}]");
                let video = format!("(bestvideo*[height={h}][ext=mp4]/bestvideo*{cap})");
                (video, cap)
            }
        };
        format!("{video}+(bestaudio[ext=m4a]/bestaudio)/best{cap}[vcodec!=?none]/bestvideo{cap}")
    }
}

#[derive(serde::Serialize, Debug)]
pub struct Metadata {
    pub title: String,
    pub heights: Vec<u32>,
    pub duration: Option<f64>,
    pub subtitles: Vec<Subtitle>,
}

#[derive(serde::Serialize, Debug, PartialEq, Eq)]
pub struct Subtitle {
    pub code: String,
    pub name: String,
    pub automatic: bool,
}

/// yt-dlp accepts patterns and special words in --sub-langs. Only allow a
/// single, literal language identifier, including regional and source tags.
pub(crate) fn subtitle_code(code: &str) -> bool {
    let mut tags = code.split('-');
    let language = tags.next().unwrap_or_default();
    code.len() <= 48
        && (2..=3).contains(&language.len())
        && language.bytes().all(|c| c.is_ascii_alphabetic())
        && !language.eq_ignore_ascii_case("all")
        && tags.all(|tag| {
            (1..=12).contains(&tag.len()) && tag.bytes().all(|c| c.is_ascii_alphanumeric())
        })
}

pub(crate) fn label(text: &str, max: usize) -> String {
    text.trim()
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(max)
        .collect()
}

fn subtitles(video: &Value) -> Vec<Subtitle> {
    let mut choices = Vec::new();
    for (kind, automatic) in [("subtitles", false), ("automatic_captions", true)] {
        let Some(tracks) = video[kind].as_object() else {
            continue;
        };
        for (code, versions) in tracks {
            if !subtitle_code(code) {
                continue;
            }
            let Some(track) = versions.as_array().and_then(|items| {
                items.iter().find(|item| {
                    matches!(item["ext"].as_str(), Some("vtt" | "srt"))
                        && item["url"]
                            .as_str()
                            .is_some_and(|s| s.starts_with("https://") || s.starts_with("http://"))
                })
            }) else {
                continue;
            };
            let name = label(track["name"].as_str().unwrap_or_default(), 100);
            choices.push(Subtitle {
                name: if name.is_empty() { code.clone() } else { name },
                code: code.clone(),
                automatic,
            });
            if choices.len() == 512 {
                return choices;
            }
        }
    }
    choices
}

pub fn metadata(json: &str) -> Result<Metadata> {
    let root: Value = serde_json::from_str(json).context("Invalid yt-dlp metadata")?;
    // Twitter can return a playlist for one post. Do not combine resolutions
    // or durations from different videos into a single set of choices.
    let video = match root.get("entries") {
        Some(Value::Array(entries)) => entries
            .iter()
            .find(|entry| entry.is_object())
            .context("No video in this post")?,
        None | Some(Value::Null) => &root,
        _ => anyhow::bail!("Invalid yt-dlp playlist"),
    };
    ensure!(
        video.as_object().is_some_and(|v| !v.is_empty()),
        "Missing video metadata"
    );
    let title = [&video["title"], &root["title"], &video["id"]]
        .into_iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or("Video")
        .to_owned();
    let duration = video["duration"]
        .as_f64()
        .filter(|d| d.is_finite() && *d >= 0.0);
    let mut heights: Vec<_> = match &video["formats"] {
        Value::Array(formats) if !formats.is_empty() => {
            formats.iter().filter_map(video_height).collect()
        }
        Value::Array(_) | Value::Null => video_height(video).into_iter().collect(),
        _ => anyhow::bail!("Invalid yt-dlp format list"),
    };
    heights.sort_unstable_by(|a, b| b.cmp(a));
    heights.dedup();
    Ok(Metadata {
        title: label(&title, 300),
        heights,
        duration,
        subtitles: subtitles(video),
    })
}

fn video_height(format: &Value) -> Option<u32> {
    let h = format["height"].as_f64()?;
    if !(1.0..=f64::from(MAX_HEIGHT)).contains(&h) || h.fract() != 0.0 {
        return None;
    }
    // The codec can be absent on direct MP4 links. An explicit "none" means
    // there is no video stream, even if the format includes dimensions.
    if !matches!(format["has_drm"], Value::Null | Value::Bool(false))
        || format["vcodec"] == "none"
        || format["protocol"] == "mhtml"
        || format["resolution"] == "audio only"
        || matches!(
            format["ext"].as_str(),
            Some("mhtml" | "m4a" | "mp3" | "opus" | "aac")
        )
        || format["format_note"].as_str().is_some_and(|note| {
            note.eq_ignore_ascii_case("storyboard") || note.eq_ignore_ascii_case("audio only")
        })
    {
        return None;
    }
    Some(h as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_individual_videos_and_indexed_posts() {
        for url in [
            "https://www.youtube.com/watch?list=PL123&v=abCD12_34-x&t=20",
            "HTTP://M.YOUTUBE.COM:80/shorts/abCD12_34-x/",
            "https://youtube.com/live/abCD12_34-x?si=test",
            "https://music.youtube.com/watch?v=abCD12_34-x",
            "https://youtube.com/embed/abCD12_34-x",
            "https://www.youtube-nocookie.com/embed/abCD12_34-x?start=30",
            "https://youtu.be/abCD12_34-x#t=1",
            "https://x.com/sample_1/status/12345?s=20",
            "https://mobile.twitter.com/sample/status/12345/video/1",
            "https://x.com/sample/status/123/photo/1",
            "https://m.x.com/i/web/status/12345/video/2/",
            "https://twitter.com/i/web/status/12345",
            "https://mobile.x.com/i/status/12345",
            "https://www.twitter.com/statuses/12345",
        ] {
            assert!(supported(url), "{url}");
        }
    }

    #[test]
    fn rejects_userinfo_lookalikes_and_malformed_authorities() {
        for url in [
            "file://x.com/sample/status/1",
            "ftp://youtu.be/abCD12_34-x",
            "//x.com/sample/status/1",
            "https:///x.com/sample/status/1",
            "https://@x.com/sample/status/1",
            "https://user:pass@youtu.be/abCD12_34-x",
            "https://youtube.com@outside.test/watch?v=abCD12_34-x",
            "https://outside.test@youtube.com/watch?v=abCD12_34-x",
            "https://x.com:8080/sample/status/1",
            "https://x.com.evil.test/sample/status/1",
            "https://notyoutube.com/watch?v=abCD12_34-x",
            "https://random.youtube.com/watch?v=abCD12_34-x",
            "https://x.com\\sample/status/1",
            "https://x.co\tm/sample/status/1",
            "https://%78.com/sample/status/1",
        ] {
            assert!(!supported(url), "{url:?}");
        }
    }

    #[test]
    fn rejects_profiles_playlists_and_invalid_ids() {
        for url in [
            "https://youtube.com/",
            "https://youtube.com/playlist?list=PL123",
            "https://youtube.com/watch?list=PL123",
            "https://youtube.com/watch?v=",
            "https://youtube.com/watch?v=abCD12_34-x&v=abCD12_34-x",
            "https://youtube.com/shorts/abc",
            "https://youtu.be/abCD12_34-x/more",
            "https://youtube-nocookie.com/embed/videoseries?list=PL123",
            "https://youtube.com/embed/live_stream?channel=sample",
            "https://x.com/sample",
            "https://x.com/sample/status/not-a-number",
            "https://x.com/sample/status/123/video/0",
            "https://x.com/sample/status/123/photo/0",
            "https://x.com/sample/status/123/video/1/more",
            "https://twitter.com/i/web/status/",
        ] {
            assert!(!supported(url), "{url}");
        }
    }

    #[test]
    fn playlist_discovery_only_uses_the_canonical_youtube_list_id() {
        for link in [
            "https://youtube.com/playlist?list=PL_45-x&si=unused",
            "https://music.youtube.com/playlist?list=PL_45-x",
            "https://www.youtube.com/watch?v=abCD12_34-x&list=PL_45-x&index=2",
            "https://m.youtube.com/watch?list=PL_45-x",
            "https://youtu.be/abCD12_34-x?list=PL_45-x",
            "https://www.youtube-nocookie.com/embed/videoseries?list=PL_45-x",
        ] {
            assert_eq!(
                playlist_url(link).as_deref(),
                Some("https://www.youtube.com/playlist?list=PL_45-x")
            );
        }
        for link in [
            "https://youtube.com/playlist?list=PL123&list=PL456",
            "https://youtube.com/playlist?list=PL123%26evil",
            "https://youtube.com/playlist?list=PL123%2F..",
            "https://youtube.com/playlist?list=",
            "https://youtube.com/playlist",
            "https://x.com/user/status/1234?list=PL123",
            "https://youtube.com/channel/profile?list=PL123",
            "https://youtube.com.evil.test/playlist?list=PL123",
            "https://user@youtube.com/playlist?list=PL123",
            "https://youtube.com:8080/playlist?list=PL123",
            "https://youtu.be/invalid?list=PL123",
        ] {
            assert!(playlist_url(link).is_none(), "{link}");
        }
        assert!(
            playlist_url(&format!(
                "https://youtube.com/playlist?list={}",
                "x".repeat(129)
            ))
            .is_none()
        );
    }

    #[test]
    fn metadata_lists_literal_text_tracks_without_exposing_source_urls() -> Result<()> {
        let meta = metadata(
            r#"{
            "title":"Sample",
            "subtitles":{
                "en-US":[{"ext":"json3"},{"ext":"vtt","url":"https://local.test/a?token=secret","name":"English"}],
                "all":[{"ext":"srt","url":"https://local.test/a"}],
                "en.*":[{"ext":"srt","url":"https://local.test/a"}],
                "fr":[{"ext":"json3","url":"https://local.test/other"}],
                "live_chat":[{"ext":"json","url":"https://local.test/chat"}]
            },
            "automatic_captions":{
                "en-US":[{"ext":"srt","url":"https://local.test/auto"}],
                "zh-Hans-orig":[{"ext":"vtt","url":"https://local.test/chinese","name":"中文"}]
            }
        }"#,
        )?;
        assert_eq!(meta.subtitles.len(), 3);
        assert_eq!(meta.subtitles[0].name, "English");
        assert!(!meta.subtitles[0].automatic);
        assert_eq!(meta.subtitles[1].code, "en-US");
        assert!(meta.subtitles[1].automatic);
        assert_eq!(meta.subtitles[2].code, "zh-Hans-orig");
        assert!(!serde_json::to_string(&meta)?.contains("local.test"));
        for code in [
            "", "a", "-en", "en,es", "all", "ALL", "he/iw", "pt_", "en--US", "../en", "en.*",
        ] {
            assert!(!subtitle_code(code), "{code}");
        }
        Ok(())
    }

    #[test]
    fn parses_only_known_choices_and_bounded_heights() {
        assert_eq!(parse_quality("best").unwrap(), Quality::Best);
        assert_eq!(parse_quality("audio").unwrap(), Quality::Audio);
        assert_eq!(parse_quality("gif").unwrap(), Quality::Gif);
        for h in [1, 720, 1080, 4320, 16_384] {
            assert_eq!(
                parse_quality(&format!("height:{h}")).unwrap(),
                Quality::Height(h)
            );
        }
        for bad in [
            "",
            "1080p",
            "height:",
            "height:+1",
            "height:-1",
            "height:0",
            "height:16385",
            "height:4294967296",
            "height:720/best",
            "bestvideo+bestaudio",
        ] {
            assert!(parse_quality(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn ranks_video_before_combined_fallback_and_keeps_all_caps() {
        let best = Quality::Best.selector();
        assert!(best.starts_with("bestvideo*+"));
        assert!(!best.contains("height"));
        assert!(best.contains("bestaudio"));
        assert!(best.ends_with("/bestvideo"));

        let capped = Quality::Height(1080).selector();
        assert!(capped.starts_with("(bestvideo*[height=1080][ext=mp4]/bestvideo*[height<=1080])+"));
        assert!(capped.ends_with("/best[height<=1080][vcodec!=?none]/bestvideo[height<=1080]"));
        assert_eq!(
            Quality::Audio.selector(),
            "bestaudio[ext=m4a]/bestaudio/best"
        );
        assert_eq!(
            Quality::Gif.selector(),
            "bestvideo*[height<=720]/bestvideo*[height<=?720]/worstvideo*[height>720]"
        );
    }

    #[test]
    fn lists_only_distinct_selectable_video_heights() {
        let info = metadata(
            r#"{
            "title":" Example clip ", "duration":12.375,
            "formats":[
                {"height":720,"vcodec":"avc1","acodec":"none"},
                {"height":1080,"ext":"mp4"},
                {"height":720,"vcodec":"vp9"},
                {"height":2160.0,"vcodec":"av01","has_drm":false},
                {"height":4320,"has_drm":true},
                {"height":1440,"has_drm":"maybe"},
                {"height":360,"vcodec":"none"},
                {"height":240,"format_note":"storyboard"},
                {"height":180,"protocol":"mhtml"},
                {"height":90,"ext":"mhtml"},
                {"height":480,"ext":"m4a"},
                {"height":0},{"height":-1},{"height":1.5},{"height":16385},{}
            ]
        }"#,
        )
        .unwrap();
        assert_eq!(info.title, "Example clip");
        assert_eq!(info.duration, Some(12.375));
        assert_eq!(info.heights, [2160, 1080, 720]);
    }

    #[test]
    fn uses_first_video_in_post_without_mixing_in_other_entries() {
        let info = metadata(
            r#"{
            "_type":"playlist", "title":"Post", "duration":20,
            "entries":[null,
                {"title":"Clip one","formats":[{"height":480,"acodec":"none"}]},
                {"title":"Clip two","duration":10,"formats":[{"height":1080}]}
            ]
        }"#,
        )
        .unwrap();
        assert_eq!(info.title, "Clip one");
        assert_eq!(info.duration, None);
        assert_eq!(info.heights, [480]);
    }

    #[test]
    fn accepts_direct_and_dimensionless_clips_and_rejects_invalid_metadata() {
        let info = metadata(r#"{"title":"Post","entries":[{"height":320}]}"#).unwrap();
        assert_eq!(info.title, "Post");
        assert_eq!(info.heights, [320]);
        let silent = metadata(r#"{"id":"123","formats":[{"ext":"mp4","acodec":"none"}]}"#).unwrap();
        assert_eq!(silent.title, "123");
        assert!(silent.heights.is_empty());
        for bad in [
            "",
            "null",
            "[]",
            "{}",
            r#"{"entries":[]}"#,
            r#"{"formats":false}"#,
        ] {
            assert!(metadata(bad).is_err(), "{bad}");
        }
    }
}
