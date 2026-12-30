//! Pick a single portable filename. Never treat a server's suggestion as a path.

use percent_encoding::percent_decode_str;
use url::Url;

#[cfg(windows)]
const MAX_UNITS: usize = 180;
#[cfg(unix)]
const MAX_UNITS: usize = 255;
const FALLBACK: &str = "download";

pub(crate) fn units(value: &str) -> usize {
    #[cfg(windows)]
    {
        value.encode_utf16().count()
    }
    #[cfg(unix)]
    {
        value.len()
    }
}

/// RFC 6266. Prefer a decodable extended filename over the legacy parameter,
/// regardless of order. Quoted semicolons belong to their parameter value.
pub fn from_disposition(header: &str) -> Option<String> {
    if header.contains(['\r', '\n', '\0']) {
        return None;
    }
    let mut quoted = false;
    let mut escaped = false;
    let parameters = header.split(|c| {
        if escaped {
            escaped = false;
        } else if quoted && c == '\\' {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        } else if !quoted && c == ';' {
            return true;
        }
        false
    });
    let mut legacy = None;
    for parameter in parameters {
        let Some((key, value)) = parameter.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let extended = key.eq_ignore_ascii_case("filename*");
        if !extended && !key.eq_ignore_ascii_case("filename") {
            continue;
        }
        let Some(value) = unquote(value.trim()) else {
            continue;
        };
        if extended {
            if let Some(name) = decode_extended(&value).and_then(|v| clean_leaf(&v)) {
                return Some(name);
            }
        } else if legacy.is_none() {
            // Ordinary filename= uses literal percent signs, unlike filename*=.
            legacy = clean_leaf(&value);
        }
    }
    legacy
}

fn unquote(value: &str) -> Option<String> {
    if !value.starts_with('"') {
        return (!value.contains('"')).then(|| value.to_owned());
    }
    let mut chars = value
        .strip_prefix('"')?
        .strip_suffix('"')?
        .chars()
        .peekable();
    let mut result = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => return None,
            '\\' => match chars.peek()? {
                '"' | '\\' | ';' => result.push(chars.next()?),
                // Some servers send literal Windows paths with single slashes.
                _ => result.push('\\'),
            },
            _ => result.push(c),
        }
    }
    Some(result)
}

fn decode_extended(value: &str) -> Option<String> {
    let (charset, rest) = value.split_once('\'')?;
    let (_, encoded) = rest.split_once('\'')?;
    // percent_decode_str intentionally tolerates broken escapes. A bad
    // extended parameter should instead fall back to the plain filename.
    if encoded
        .split('%')
        .skip(1)
        .any(|part| part.len() < 2 || !part.as_bytes()[..2].iter().all(u8::is_ascii_hexdigit))
    {
        return None;
    }
    let decoded = percent_decode_str(encoded);
    if charset.eq_ignore_ascii_case("utf-8") {
        Some(decoded.decode_utf8().ok()?.into_owned())
    } else if charset.eq_ignore_ascii_case("iso-8859-1") {
        Some(decoded.map(char::from).collect())
    } else if charset.eq_ignore_ascii_case("us-ascii") {
        let text = decoded.decode_utf8().ok()?;
        text.is_ascii().then(|| text.into_owned())
    } else {
        None
    }
}

/// Query strings and fragments are never part of the suggested filename.
pub fn from_url(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|url| url_leaf(&url))
        .unwrap_or_else(|| FALLBACK.to_owned())
}

fn url_leaf(url: &Url) -> Option<String> {
    let leaf = url.path_segments()?.next_back()?;
    clean_leaf(&percent_decode_str(leaf).decode_utf8_lossy())
}

/// The disposition argument is the filename already decoded by from_disposition.
/// Never borrow an extension from a URL to decorate an explicit server name.
pub fn response_name(
    original: &reqwest::Url,
    final_url: &reqwest::Url,
    disposition: Option<&str>,
    mime: Option<&str>,
) -> String {
    let name = disposition
        .and_then(clean_leaf)
        .or_else(|| {
            // A signed CDN redirect may end in an opaque ID. Prefer a useful
            // filename on either URL, with the final URL winning ties.
            [original, final_url]
                .into_iter()
                .filter_map(url_leaf)
                .max_by_key(|leaf| url_name_rank(leaf))
        })
        .unwrap_or_else(|| FALLBACK.to_owned());
    if !name.contains('.')
        && let Some(extension) = mime.and_then(mime_extension)
    {
        return compose(&format!("{name}.{extension}"), "");
    }
    name
}

fn url_name_rank(name: &str) -> u8 {
    match name.rsplit_once('.') {
        Some((_, ext)) => match ext.to_ascii_lowercase().as_str() {
            "php" | "asp" | "aspx" | "ashx" | "cgi" | "jsp" => 0,
            _ => 2,
        },
        None if name.eq_ignore_ascii_case(FALLBACK) => 0,
        None => 1,
    }
}

// Allow known file formats only. Never turn an arbitrary MIME subtype or a
// parameter supplied by a remote server into an executable or script extension.
fn mime_extension(mime: &str) -> Option<&'static str> {
    let kind = mime.split(';').next()?.trim().to_ascii_lowercase();
    Some(match kind.as_str() {
        "application/zip" | "application/x-zip-compressed" => "zip",
        "application/x-7z-compressed" => "7z",
        "application/vnd.rar" | "application/x-rar-compressed" => "rar",
        "application/gzip" | "application/x-gzip" => "gz",
        "application/x-tar" => "tar",
        "application/x-xz" => "xz",
        "application/pdf" => "pdf",
        "text/plain" => "txt",
        "image/jpeg" | "image/jpg" | "image/pjpeg" => "jpg",
        "image/png" | "image/x-png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/avif" => "avif",
        "image/bmp" => "bmp",
        "image/jxl" => "jxl",
        "image/apng" => "apng",
        "image/heic" => "heic",
        "image/heif" => "heif",
        "image/tiff" => "tif",
        "audio/mpeg" => "mp3",
        "audio/flac" => "flac",
        "audio/wav" | "audio/x-wav" => "wav",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/x-matroska" => "mkv",
        "video/quicktime" => "mov",
        "video/ogg" => "ogv",
        "video/mpeg" => "mpeg",
        "video/x-m4v" => "m4v",
        _ => return None,
    })
}

/// A media button represents an image or a video, never an arbitrary file.
/// Use the response MIME for its extension, even for extensionless CDN links
/// or a misleading server attachment name. Do not accept SVG or playlists.
pub fn asset_name(name: &str, mime: &str, kind: crate::wire::AssetKind) -> Option<String> {
    use crate::wire::AssetKind;
    let category = match kind {
        AssetKind::Image => "image/",
        AssetKind::Video => "video/",
    };
    let mime = mime.trim().to_ascii_lowercase();
    if !mime.starts_with(category) {
        return None;
    }
    let suffix = mime_extension(&mime)?;
    let name = sanitize(name);
    let stem = name
        .rsplit_once('.')
        .filter(|(_, ext)| {
            ext.len() <= 8
                && ext.bytes().all(|b| b.is_ascii_alphanumeric())
                && ext.bytes().any(|b| b.is_ascii_alphabetic())
        })
        .map_or(name.as_str(), |(base, _)| base);
    Some(sanitize(&format!("{stem}.{suffix}")))
}

/// Return a usable filename even for empty input or path-like strings.
pub fn sanitize(input: &str) -> String {
    clean_leaf(input).unwrap_or_else(|| FALLBACK.to_owned())
}

fn clean_leaf(input: &str) -> Option<String> {
    let leaf = input.rsplit(['/', '\\']).next()?;
    let cleaned: String = leaf.chars().filter_map(clean_char).collect();
    let leaf = cleaned.trim_matches(trim_edge);
    (!leaf.is_empty()).then(|| compose(leaf, ""))
}

fn clean_char(c: char) -> Option<char> {
    if c.is_control()
        || matches!(
            c,
            '\u{ad}' | '\u{61c}' | '\u{200b}' | '\u{200e}' | '\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
        )
    {
        return None;
    }
    Some(match c {
        '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
        _ => c,
    })
}

/// Bundle members retain their exact names, including a single leading
/// dot. Only the published root needs room for a collision suffix.
#[cfg(windows)]
pub(crate) fn valid_torrent_member(name: &str) -> bool {
    let plain = name.strip_prefix('.').unwrap_or(name);
    !plain.is_empty()
        && plain.trim_matches(trim_edge) == plain
        && !reserved(plain)
        && units(name) <= 255
        && plain
            .chars()
            .all(|c| !matches!(c, '/' | '\\' | '\u{fffd}') && clean_char(c) == Some(c))
}

#[cfg(unix)]
pub(crate) fn valid_torrent_member(name: &str) -> bool {
    // Never reinterpret peer-provided names as paths or silently rename
    // members. Native Unix filenames can include colons and leading dots.
    !matches!(name, "" | "." | "..")
        && units(name) <= 255
        && name
            .chars()
            .all(|c| !matches!(c, '/' | '\\' | '\u{fffd}') && clean_char(c).is_some())
}

fn trim_edge(c: char) -> bool {
    c == '.' || c.is_whitespace() || matches!(c, '\u{200c}' | '\u{200d}')
}

fn reserved(name: &str) -> bool {
    // Windows also reserves these basenames with an extension or extra spaces.
    let base = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) || base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"))
        .is_some_and(|n| {
            matches!(n, "¹" | "²" | "³") || (n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
        })
}

/// Insert a collision suffix before the extension. Keep common tar extensions together.
pub fn numbered(name: &str, index: usize) -> String {
    let name = sanitize(name);
    if index == 0 {
        name
    } else {
        compose(&name, &format!(" ({index})"))
    }
}

fn compose(name: &str, marker: &str) -> String {
    let mut split = name.rfind('.').unwrap_or(name.len());
    if matches!(
        name[split..].to_ascii_lowercase().as_str(),
        ".gz" | ".bz2" | ".xz" | ".zst" | ".lz" | ".lzma" | ".lz4"
    ) && name[..split]
        .get(split.saturating_sub(4)..)
        .is_some_and(|s| s.eq_ignore_ascii_case(".tar"))
    {
        split -= 4;
    }
    let (stem, mut extension) = name.split_at(split);
    let budget = MAX_UNITS - marker.len();
    let min_stem = if cfg!(unix) { 4 } else { 3 };
    if units(extension) > budget - min_stem {
        // Truncating an absurdly long extension could turn it into another file type.
        extension = ".download";
    }
    let available = budget - units(extension);
    let mut stem = prefix(stem, available);
    let mut result = format!("{stem}{marker}{extension}");
    if reserved(&result) {
        stem = prefix(stem, available - 1);
        result = format!("_{stem}{marker}{extension}");
    }
    result
}

fn prefix(value: &str, units: usize) -> &str {
    let mut remaining = units;
    for (offset, c) in value.char_indices() {
        let size = if cfg!(unix) {
            c.len_utf8()
        } else {
            c.len_utf16()
        };
        if size > remaining {
            return value[..offset].trim_end_matches(trim_edge);
        }
        remaining -= size;
    }
    value
}

pub fn category(name: &str) -> &'static str {
    let Some((_, extension)) = name.rsplit_once('.') else {
        return "other";
    };
    match extension.to_ascii_lowercase().as_str() {
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "wmv" | "flv" | "m4v" | "mpg" | "mpeg" | "3gp"
        | "ogv" | "ts" | "m2ts" | "vob" => "video",
        "mp3" | "m4a" | "m4b" | "wav" | "flac" | "ogg" | "oga" | "opus" | "aac" | "wma" | "aif"
        | "aiff" | "alac" | "mid" | "midi" | "weba" => "audio",
        "jpg" | "jpeg" | "jfif" | "png" | "apng" | "gif" | "webp" | "svg" | "bmp" | "ico"
        | "tif" | "tiff" | "heic" | "heif" | "avif" | "jxl" | "psd" | "dng" | "raw" => "images",
        "pdf" | "txt" | "doc" | "docx" | "rtf" | "md" | "csv" | "tsv" | "xls" | "xlsx" | "ppt"
        | "pptx" | "odt" | "ods" | "odp" | "epub" | "mobi" | "azw3" | "html" | "htm" | "tex" => {
            "documents"
        }
        "zip" | "7z" | "rar" | "gz" | "bz2" | "xz" | "zst" | "lz" | "lzma" | "lz4" | "tar"
        | "tgz" | "tbz" | "tbz2" | "txz" | "tzst" | "cab" | "iso" | "img" => "archives",
        "exe" | "msi" | "msix" | "msixbundle" | "appx" | "appxbundle" | "msp" | "com" | "bat"
        | "cmd" | "ps1" | "apk" | "dmg" | "pkg" | "deb" | "rpm" | "jar" | "appimage" | "scr"
        | "vbs" | "sh" => "programs",
        _ => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_buttons_choose_the_extension_from_the_matching_mime() {
        use crate::wire::AssetKind::{Image, Video};
        assert_eq!(
            asset_name("abc", "image/jpeg", Image).as_deref(),
            Some("abc.jpg")
        );
        assert_eq!(
            asset_name("../photo.ps1", "IMAGE/PNG", Image).as_deref(),
            Some("photo.png")
        );
        assert_eq!(
            asset_name("intro.1080.webm", "video/mp4", Video).as_deref(),
            Some("intro.1080.mp4")
        );
        assert_eq!(
            asset_name("photo_2026.12.28", "image/jpg", Image).as_deref(),
            Some("photo_2026.12.28.jpg")
        );
        assert_eq!(
            asset_name("original.jpeg", "image/x-png", Image).as_deref(),
            Some("original.png")
        );
        assert!(asset_name("page", "text/html", Image).is_none());
        assert!(asset_name("playlist.m3u8", "application/vnd.apple.mpegurl", Video).is_none());
        assert!(asset_name("logo.svg", "image/svg+xml", Image).is_none());
        assert!(asset_name("other.mp4", "video/mp4", Image).is_none());
        assert!(asset_name("movie.mp4", "image/jpeg", Video).is_none());
        let long = asset_name(&"界".repeat(900), "image/webp", Image).unwrap();
        assert!(long.ends_with(".webp") && long.encode_utf16().count() <= MAX_UNITS);
    }

    #[test]
    fn prefers_extended_names_and_decodes_exactly_once() {
        for header in [
            "attachment; filename=old.pdf; FILENAME* = UTF-8'en'%E2%82%AC%20a+b%2520.pdf",
            "inline; filename*=utf-8''%E2%82%AC%20a+b%2520.pdf; filename=old.pdf",
        ] {
            assert_eq!(from_disposition(header).as_deref(), Some("€ a+b%20.pdf"));
        }
        assert_eq!(
            from_disposition("attachment; filename*=iso-8859-1'fr'caf%E9.mp3").as_deref(),
            Some("café.mp3")
        );
        assert_eq!(
            from_disposition("attachment;filename=100%20.txt").as_deref(),
            Some("100%20.txt")
        );
    }

    #[test]
    fn keeps_quoted_semicolons_and_unescapes_quoted_pairs() {
        assert_eq!(
            from_disposition(r#"attachment; filename="one; \"two\".txt"; size=42"#).as_deref(),
            Some("one; _two_.txt")
        );
        assert_eq!(
            from_disposition(r#"attachment; other="a; filename=wrong"; Filename = "a=b.zip""#)
                .as_deref(),
            Some("a=b.zip")
        );
        assert_eq!(
            from_disposition(r#"attachment; filename="C:\temp\music.mp3""#).as_deref(),
            Some("music.mp3")
        );
        assert_eq!(
            from_disposition("attachment; filename*=UTF-8''..%2F..%5Csetup.exe").as_deref(),
            Some("setup.exe")
        );
    }

    #[test]
    fn bad_header_hints_fall_back_instead_of_breaking_downloads() {
        for bad in [
            "UTF-8''%FF",
            "UTF-8''abc%",
            "UTF-8''%x1",
            "UTF-8''%A",
            "bogus''name",
            "UTF-8'abc",
            "UTF-8''%2E%2E",
            "US-ASCII''%C3%A9",
        ] {
            let header = format!("attachment; filename*={bad}; filename=ok.txt");
            assert_eq!(
                from_disposition(&header).as_deref(),
                Some("ok.txt"),
                "{bad}"
            );
        }
        for bad in [
            "",
            "inline",
            "attachment; name=file",
            "attachment; filename=\"\"",
            "attachment; filename=\"unclosed",
            "attachment; filename=\"..\"",
            "attachment; filename=foo\r\nX: 1",
        ] {
            assert_eq!(from_disposition(bad), None, "{bad}");
        }
    }

    #[test]
    fn url_uses_only_a_decoded_leaf() {
        assert_eq!(
            from_url("https://example.com/v1/Test+%26%20file.zip?download=secret#fragment"),
            "Test+& file.zip"
        );
        assert_eq!(
            from_url("https://example.com/%2e%2e%2Fbad%3Aname"),
            "bad_name"
        );
        assert_eq!(from_url("https://example.com/api/?file=test"), "download");
        assert_eq!(from_url("https://example.com"), "download");
        assert_eq!(from_url("bad URL"), "download");
    }

    #[test]
    fn response_prefers_a_decoded_disposition_over_both_urls() {
        let original = Url::parse("https://example.com/original.zip").unwrap();
        let redirected = Url::parse("https://cdn.example.com/other.exe").unwrap();
        let hint = from_disposition("attachment; filename*=utf-8''..%2Farchive%20%C3%A9.7z");
        assert_eq!(
            response_name(
                &original,
                &redirected,
                hint.as_deref(),
                Some("application/zip")
            ),
            "archive é.7z"
        );
        assert_eq!(
            response_name(&original, &redirected, Some("../CON"), None),
            "_CON"
        );
        assert_eq!(
            response_name(&original, &redirected, Some("readme"), Some("text/plain")),
            "readme.txt"
        );
    }

    #[test]
    fn response_prefers_a_useful_url_name_across_redirects() {
        let archive = Url::parse("https://example.com/notes%202026.tar.gz").unwrap();
        for target in [
            "https://cdn.example.com/e4353137d7?signature=private.pdf",
            "https://cdn.example.com/download.php?id=12",
            "https://cdn.example.com/",
        ] {
            let url = Url::parse(target).unwrap();
            for (first, last) in [(&archive, &url), (&url, &archive)] {
                assert_eq!(
                    response_name(first, last, None, Some("application/gzip")),
                    "notes 2026.tar.gz"
                );
            }
        }
        let renamed = Url::parse("https://cdn.example.com/latest.zip").unwrap();
        assert_eq!(
            response_name(&archive, &renamed, Some(".."), None),
            "latest.zip"
        );
    }

    #[test]
    fn response_infers_only_known_extensions_and_respects_the_length_limit() {
        let root = Url::parse("https://example.com/").unwrap();
        for (mime, name) in [
            (" Application/ZIP ; filename=evil.exe", "download.zip"),
            ("image/jpeg", "download.jpg"),
            ("audio/mpeg", "download.mp3"),
            ("video/mp4", "download.mp4"),
            ("application/octet-stream", "download"),
            ("application/x-msdownload", "download"),
            ("application/vnd.microsoft.portable-executable", "download"),
            ("text/javascript", "download"),
            ("application/exe", "download"),
            ("text/html", "download"),
        ] {
            assert_eq!(response_name(&root, &root, None, Some(mime)), name);
        }
        let long = "📦".repeat(200);
        let name = response_name(&root, &root, Some(&long), Some("application/pdf"));
        assert!(name.ends_with(".pdf"));
        assert!(name.encode_utf16().count() <= MAX_UNITS);
    }

    #[test]
    fn response_never_appends_to_an_existing_extension() {
        let url = Url::parse("https://example.com/download").unwrap();
        for name in ["a.ZIP", "a.exe", "draft.pdf", "a.b.c", "data.unknown"] {
            assert_eq!(
                response_name(&url, &url, Some(name), Some("application/zip")),
                name
            );
        }
    }

    #[test]
    fn neutralizes_windows_device_names_and_paths() {
        for device in [
            "con", "nuL", "prn", "AuX", "COM1", "LPT9", "COM¹", "LpT³", "LPT²", "CONIN$",
            "CONOUT$", "CLOCK$",
        ] {
            assert_eq!(sanitize(device), format!("_{device}"));
            let name = format!("{device} .backup.dat");
            assert_eq!(sanitize(&name), format!("_{name}"));
        }
        assert_eq!(sanitize("COM10.log"), "COM10.log");
        assert_eq!(sanitize("auxiliary.bin"), "auxiliary.bin");
        assert_eq!(sanitize(r"\\?\C:\folder/../NUL.txt"), "_NUL.txt");
        assert_eq!(sanitize("a.txt:secret"), "a.txt_secret");
        assert_eq!(sanitize(r#"a<>:"|?*b"#), "a_______b");
    }

    #[cfg(windows)]
    #[test]
    fn torrent_members_allow_dotfiles_and_full_length_components() {
        let max = format!("{}x.bin", "📦".repeat(125));
        for valid in [".gitignore", ".nomedia", ".github", ".env.local", &max] {
            assert!(valid_torrent_member(valid), "{valid}");
        }
        for invalid in [
            "",
            ".",
            "..",
            "..file",
            ".name.",
            ".CON",
            "aux.txt",
            ".LPT².log",
            ".a:b",
            "dir/file",
            "dir\\file",
            "x\u{202e}gpj",
            "x\u{fffd}",
            " file",
            "file ",
            &format!(".{max}"),
        ] {
            assert!(!valid_torrent_member(invalid), "{invalid}");
        }
        // Preserve the policy for ordinary download names and bundle roots.
        assert_eq!(sanitize(".gitignore"), "gitignore");
        assert_eq!(sanitize(&max).encode_utf16().count(), MAX_UNITS);
    }

    #[cfg(unix)]
    #[test]
    fn unix_members_and_collision_suffixes_respect_utf8_byte_lengths() {
        let name = format!("{}x.gz", "📦".repeat(63));
        assert_eq!(name.len(), 256);
        assert!(!valid_torrent_member(&name));
        assert!(valid_torrent_member(&"雪".repeat(85)));
        assert!(valid_torrent_member(".notes:2026"));
        assert!(valid_torrent_member("CON"));
        for text in ["", ".", "..", "dir/name", "dir\\name", "x\u{202e}y"] {
            assert!(!valid_torrent_member(text));
        }
        for index in [0, 1, 9999] {
            let leaf = numbered(&name, index);
            assert!(leaf.len() <= 255 && leaf.ends_with(".gz"));
            assert_eq!(sanitize(&leaf), leaf);
        }
    }

    #[test]
    fn strips_hidden_markers_but_preserves_international_names() {
        for bad in ["", " . ..  ", "..", "/foo/", "\r\n\0", "\u{200b}.\u{200e}"] {
            assert_eq!(sanitize(bad), "download");
        }
        assert_eq!(sanitize(" .env... "), "env");
        assert_eq!(sanitize("x\u{202e}gpj\u{2069}\0.exe"), "xgpj.exe");
        assert_eq!(sanitize("שלום - 山 🦀.txt"), "שלום - 山 🦀.txt");
    }

    #[test]
    fn collision_suffix_keeps_the_extension_visible() {
        assert_eq!(numbered("a/b.pdf", 0), "b.pdf");
        assert_eq!(numbered("video.part.mp4", 1), "video.part (1).mp4");
        assert_eq!(numbered("backup.TAR.GZ", 12), "backup (12).TAR.GZ");
        assert_eq!(numbered("README", 2), "README (2)");
        assert_eq!(numbered("archive.tar.xz", 5), "archive (5).tar.xz");
        assert_eq!(numbered("🍎.gz", 1), "🍎 (1).gz");
    }

    #[test]
    fn truncation_counts_utf16_units_and_reserves_the_marker() {
        let name = format!("{}.tar.zst", "📦".repeat(200));
        for n in [0, 1, 9001, usize::MAX] {
            let result = numbered(&name, n);
            assert!(result.encode_utf16().count() <= MAX_UNITS);
            assert!(result.starts_with('📦'));
            assert!(result.ends_with(".tar.zst"));
            if n != 0 {
                assert!(result.ends_with(&format!(" ({n}).tar.zst")));
            }
            assert_eq!(sanitize(&result), result);
        }
        let absurd = format!("x.{}", "a".repeat(300));
        assert_eq!(sanitize(&absurd), "x.download");
        let padded = format!("NUL{}tail", "\u{a0}".repeat(200));
        assert_eq!(sanitize(&padded), "_NUL");
    }

    #[test]
    fn category_uses_the_final_extension_case_insensitively() {
        for (name, expected) in [
            ("movie.MKV", "video"),
            ("podcast.m4a", "audio"),
            ("art.JPg", "images"),
            ("report.pdf", "documents"),
            ("snapshot.tar.gz", "archives"),
            ("picture.png.EXE", "programs"),
            ("README", "other"),
            ("file.bin", "other"),
        ] {
            assert_eq!(category(name), expected);
        }
    }
}
