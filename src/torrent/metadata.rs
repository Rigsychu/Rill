//! Validate a complete v1 manifest before handing its paths to filesystem storage.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    str,
};

use anyhow::{Context, Result, bail, ensure};
use url::Url;

use crate::names;

const MAX_META: usize = 8 * 1024 * 1024;
const MAX_LINK: usize = 16 * 1024;
const MAX_FILES: usize = 10_000;
const MAX_TRACKERS: usize = 256;
const MAX_COMPONENTS: usize = 24;
const MAX_TOTAL: u64 = 4 * 1024_u64.pow(4);
const MAX_PIECE: u32 = 32 * 1024 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct Entry {
    pub path: PathBuf,
    pub size: u64,
    /// rqbit indexes the original dictionary, including BEP 47 padding.
    pub id: usize,
    pub offset: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct Manifest {
    pub hash: String,
    pub trackers: Vec<String>,
    pub name: String,
    pub private: bool,
    pub multi: bool,
    /// Paths relative to an explicit output_folder. Padding is never materialized.
    pub files: Vec<Entry>,
    pub piece_length: u64,
    /// Protocol byte count, including BEP 47 padding.
    pub total: u64,
}

// Limit container sizes and integer widths before the typed decoder allocates
// its vectors. Skip opaque strings (notably the binary piece hashes) by length.
struct Envelope<'a> {
    rest: &'a [u8],
    values: usize,
}

impl<'a> Envelope<'a> {
    fn string(&mut self) -> Option<&'a [u8]> {
        let n = self.rest.iter().take(9).position(|b| *b == b':')?;
        let digits = &self.rest[..n];
        if (n > 1 && digits[0] == b'0') || !digits.iter().all(u8::is_ascii_digit) {
            return None;
        }
        let len = str::from_utf8(digits).ok()?.parse::<usize>().ok()?;
        let (s, rest) = self.rest[n + 1..].split_at_checked(len)?;
        self.rest = rest;
        Some(s)
    }

    fn scan(&mut self, depth: usize, key: &[u8]) -> Option<()> {
        self.values += 1;
        if depth > 32 || self.values > 350_000 {
            return None;
        }
        let (&tag, tail) = self.rest.split_first()?;
        match tag {
            b'd' | b'l' => {
                self.rest = tail;
                let mut keys = HashSet::new();
                let mut count = 0;
                while *self.rest.first()? != b'e' {
                    count += 1;
                    if count > MAX_FILES
                        || (key == b"path" && tag == b'l' && count > MAX_COMPONENTS)
                    {
                        return None;
                    }
                    let child = if tag == b'd' {
                        let k = self.string()?;
                        keys.insert(k).then_some(k)?
                    } else {
                        &[][..]
                    };
                    self.scan(depth + 1, child)?;
                }
                self.rest = &self.rest[1..];
            }
            b'i' => {
                let n = tail.iter().take(21).position(|b| *b == b'e')?;
                let digits = str::from_utf8(&tail[..n]).ok()?;
                if digits.starts_with(['+', '0']) && digits != "0" || digits.starts_with("-0") {
                    return None;
                }
                let v = digits.parse::<i64>().ok()?;
                if (key == b"piece length" && u32::try_from(v).is_err())
                    || (key == b"private" && !matches!(v, 0 | 1))
                {
                    return None;
                }
                self.rest = &tail[n + 1..];
            }
            _ => {
                self.string()?;
            }
        }
        Some(())
    }
}

fn path_key(path: &Path) -> String {
    let name = path.to_string_lossy();
    // A Unix volume can be case-sensitive or normalization-insensitive.
    // Compare the actual inode identities during staging as well.
    #[cfg(unix)]
    {
        name.into_owned()
    }
    #[cfg(windows)]
    {
        name.to_uppercase()
    }
}

pub(crate) fn parse(bytes: &[u8]) -> Result<Manifest> {
    ensure!(bytes.len() <= MAX_META, "Torrent metadata exceeds 8 MiB");
    let mut envelope = Envelope {
        rest: bytes,
        values: 0,
    };
    ensure!(
        envelope.scan(0, b"").is_some() && envelope.rest.is_empty(),
        "Malformed or excessively complex torrent metadata"
    );
    // librqbit hashes the original info dictionary's byte slice, including
    // unknown fields. Re-serializing the parsed struct would change this ID.
    let meta = librqbit::torrent_from_bytes(bytes)
        .map_err(|_| anyhow::anyhow!("Expected a BitTorrent v1 file with piece hashes"))?;
    let mut trackers = Vec::new();
    for (i, address) in meta.iter_announce().enumerate() {
        ensure!(i < MAX_TRACKERS, "Too many torrent trackers");
        // A trackerless magnet may be represented by an empty announce string.
        if !address.0.is_empty() {
            trackers.push(tracker(
                str::from_utf8(address.0).context("Invalid torrent tracker")?,
            )?);
        }
    }
    let hash = meta.info_hash.as_string();
    let info = meta.info.data;
    ensure!(
        info.symlink_path.is_none() && !info.attr.is_some_and(|attr| attr.0.contains(&b'l')),
        "Torrent links are not supported"
    );
    // Validate arithmetic before librqbit computes lengths and chunk offsets.
    let total = match (&info.files, info.length) {
        (None, Some(len)) => len,
        (Some(files), None) if (1..=MAX_FILES).contains(&files.len()) => files
            .iter()
            .try_fold(0u64, |sum, file| sum.checked_add(file.length))
            .context("Torrent payload is too large")?,
        _ => bail!("Expected one file or a list of up to 10,000 torrent files"),
    };
    ensure!(
        (1..=MAX_TOTAL).contains(&total),
        "Expected a nonempty torrent of at most 4 TiB"
    );
    ensure!(
        (1..=MAX_PIECE).contains(&info.piece_length),
        "Invalid torrent piece size"
    );
    let count = total.div_ceil(u64::from(info.piece_length));
    ensure!(
        info.pieces.0.len() as u64 == count * 20,
        "Torrent piece hashes do not cover the declared file sizes"
    );
    let multi = info.files.is_some();
    let private = info.private;
    ensure!(
        !private || !trackers.is_empty(),
        "A private torrent needs a tracker"
    );
    let validated = info.validate().context("Invalid torrent file layout")?;
    let name = validated
        .name()
        .context("Torrent has no name")?
        .into_owned();
    // The published root follows the same naming rules as any other job.
    // Only members inside a bundle can use the entire Windows component limit.
    #[cfg(windows)]
    let root_error = "Unsupported torrent output name. Use a Windows filename of up to 180 UTF-16 units without a leading dot.";
    #[cfg(unix)]
    let root_error = "Unsupported torrent output name. Use a portable filename of up to 255 UTF-8 bytes without a leading dot.";
    ensure!(
        !name.contains('\u{fffd}') && names::sanitize(&name) == name,
        root_error
    );
    let mut files = Vec::new();
    let mut paths = HashSet::new();
    for (id, details) in validated.iter_file_details_ext().enumerate() {
        let file = details.details;
        let attrs = file.attrs();
        ensure!(
            !attrs.symlink && file.symlink_path.is_none(),
            "Torrent links are not supported"
        );
        let mut path = PathBuf::new();
        let mut units = 0;
        for (index, component) in file.filename.iter_components().enumerate() {
            units += names::units(&component) + usize::from(index > 0);
            ensure!(
                index < MAX_COMPONENTS && units <= 512,
                "Torrent path is too long"
            );
            ensure!(
                names::valid_torrent_member(&component),
                "A torrent file or folder name is invalid or too long"
            );
            path.push(component.as_ref());
        }
        // BEP 47 marks padding by attribute. Real dotfiles retain their bytes
        // and their picker index even under a similarly named directory.
        if attrs.padding {
            continue;
        }
        ensure!(paths.insert(path_key(&path)), "Torrent filenames collide");
        files.push(Entry {
            path,
            size: file.len,
            id,
            offset: details.offset,
        });
    }
    ensure!(
        files.iter().any(|file| file.size > 0),
        "Torrent contains no file data"
    );
    for file in &files {
        for folder in file.path.ancestors().skip(1) {
            ensure!(
                !paths.contains(&path_key(folder)),
                "A torrent path is both a file and a folder"
            );
        }
    }
    Ok(Manifest {
        hash,
        trackers,
        name,
        private,
        multi,
        files,
        piece_length: u64::from(validated.info().piece_length),
        total,
    })
}

fn tracker(raw: &str) -> Result<String> {
    let invalid = "Expected an HTTP, HTTPS or UDP tracker without credentials";
    ensure!(
        raw.len() <= 4096
            && !raw.contains(['\\', '#'])
            && !raw.contains(char::is_whitespace)
            && !raw.contains(char::is_control),
        invalid
    );
    let (_, rest) = raw.split_once("://").context(invalid)?;
    let host = rest.split(['/', '?']).next().unwrap_or_default();
    ensure!(!host.is_empty() && !host.contains('@'), invalid);
    let url = Url::parse(raw).context(invalid)?;
    ensure!(
        url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.port() != Some(0)
            && (matches!(url.scheme(), "http" | "https")
                || (url.scheme() == "udp" && url.port().is_some())),
        invalid
    );
    Ok(url.into())
}

fn btih(value: &str) -> Result<String> {
    let text = value.to_ascii_uppercase();
    ensure!(
        (text.len() == 40 && text.bytes().all(|b| b.is_ascii_hexdigit()))
            || (text.len() == 32 && text.bytes().all(|b| matches!(b, b'A'..=b'Z' | b'2'..=b'7'))),
        "Invalid BitTorrent v1 hash"
    );
    // Give the library only a single validated hash, never arbitrary magnet
    // extensions such as select-only ranges.
    Ok(
        librqbit::Magnet::parse(&format!("magnet:?xt=urn:btih:{text}"))?
            .as_id20()
            .context("Expected a BitTorrent v1 hash")?
            .as_string(),
    )
}

// Some hybrid links number their exact topics (xt.1, xt.2, ...). Normalize
// these to the same single v1 hash as an unnumbered xt before peer lookup.
fn exact_topic(key: &str) -> bool {
    key == "xt"
        || key
            .strip_prefix("xt.")
            .is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))
}

/// Return a canonical v1 link, its lowercase hex info hash and a display name.
pub(crate) fn magnet(raw: &str) -> Result<(String, String, String)> {
    ensure!(raw.len() <= MAX_LINK, "Magnet link exceeds 16 KiB");
    ensure!(
        raw.get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case("magnet:?"))
            && !raw.contains(char::is_control)
            && !raw.contains('#'),
        "Invalid magnet link"
    );
    let mut hash = None;
    let mut name = None;
    let mut trackers = Vec::new();
    for (key, value) in url::form_urlencoded::parse(&raw.as_bytes()[8..]) {
        ensure!(
            !key.contains(char::is_control) && !value.contains(char::is_control),
            "Magnet link contains control characters"
        );
        match key.to_ascii_lowercase().as_str() {
            key if exact_topic(key)
                && value
                    .get(..9)
                    .is_some_and(|s| s.eq_ignore_ascii_case("urn:btih:")) =>
            {
                let next = btih(&value[9..])?;
                ensure!(
                    hash.as_ref().is_none_or(|old| old == &next),
                    "Conflicting magnet hashes"
                );
                hash = Some(next);
            }
            "dn" if name.is_none() && !value.trim().is_empty() => {
                name = Some(names::sanitize(&value));
            }
            "tr" if !value.is_empty() => {
                let address = tracker(&value)?;
                if !trackers.contains(&address) {
                    ensure!(trackers.len() < MAX_TRACKERS, "Too many magnet trackers");
                    trackers.push(address);
                }
            }
            _ => {}
        }
    }
    let hash = hash.context("This magnet link needs a BitTorrent v1 (btih) hash")?;
    let mut link = Url::parse(&format!("magnet:?xt=urn:btih:{hash}"))?;
    if let Some(label) = &name {
        link.query_pairs_mut().append_pair("dn", label);
    }
    for address in trackers {
        link.query_pairs_mut().append_pair("tr", &address);
    }
    ensure!(
        link.as_str().len() <= MAX_LINK,
        "Normalized magnet link exceeds 16 KiB"
    );
    let name = name.unwrap_or_else(|| format!("Torrent {}", &hash[..10]));
    Ok((link.into(), hash, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Five synthetic payload bytes ("hello") and one original info dictionary.
    // The extra x entry tests that the hash covers fields unknown to the decoder.
    const INFO: &[u8] = b"d6:lengthi5e4:name8:demo.txt12:piece lengthi16384e6:pieces20:\
        \xaa\xf4\xc6\x1d\xdc\xc5\xe8\xa2\xda\xbe\xde\x0f\x3b\x48\x2c\xd9\xae\xa9\x43\x4d\
        7:privatei1e1:x3:rawe";
    const HASH: &str = "c8590e192b0c00c3487fc10788f13775dadc5a1d";
    const BASE32: &str = "ZBMQ4GJLBQAMGSD7YEDYR4JXOXNNYWQ5";
    const LOCAL: &str = "http://127.0.0.1:34567/announce";

    fn single(tracker: &str) -> Vec<u8> {
        let prefix = format!("d8:announce{}:{tracker}4:info", tracker.len());
        [prefix.as_bytes(), INFO, b"e"].concat()
    }

    fn bundle(files: &str) -> Vec<u8> {
        format!("d4:infod5:filesl{files}e4:name6:Bundle12:piece lengthi16384e6:pieces20:abcdefghijklmnopqrstee").into_bytes()
    }

    #[test]
    fn original_info_bytes_determine_the_hash() -> Result<()> {
        let parsed = parse(&single(LOCAL))?;
        assert_eq!(parsed.hash, HASH);
        assert_eq!(parsed.name, "demo.txt");
        assert_eq!(parsed.files.len(), 1);
        assert_eq!(parsed.files[0].path, PathBuf::from("demo.txt"));
        assert_eq!(parsed.files[0].size, 5);
        assert!(parsed.private && !parsed.multi);
        assert_eq!(parsed.total, 5);
        assert!(parse(&single("")).is_err());
        let mut public = single("");
        let field = b"7:privatei1e";
        let index = public
            .windows(field.len())
            .position(|s| s == field)
            .unwrap();
        public[index + field.len() - 2] = b'0';
        assert!(!parse(&public)?.private);
        assert!(parse(&single("https://account@tracker.invalid/a")).is_err());
        Ok(())
    }

    #[test]
    fn multi_file_paths_match_explicit_output_folder_and_skip_pads() -> Result<()> {
        let meta = parse(&bundle(concat!(
            "d6:lengthi1e4:pathl3:oneee",
            "d4:attr1:p6:lengthi2e4:pathl4:.pad1:2ee",
            "d6:lengthi2e4:pathl3:dir3:twoee",
            "d4:attr1:p6:lengthi2e4:pathl4:.pad1:2ee",
            "d6:lengthi0e4:pathl5:emptyee"
        )))?;
        assert!(meta.multi && !meta.private);
        assert_eq!(meta.name, "Bundle");
        assert_eq!(meta.total, 7);
        assert_eq!(
            meta.files
                .iter()
                .map(|f| (f.path.clone(), f.size, f.id, f.offset))
                .collect::<Vec<_>>(),
            [
                (PathBuf::from("one"), 1, 0, 0),
                (PathBuf::from("dir").join("two"), 2, 2, 3),
                (PathBuf::from("empty"), 0, 4, 7)
            ]
        );
        Ok(())
    }

    #[test]
    fn padding_prefixes_are_virtual_and_require_the_padding_attribute() -> Result<()> {
        let first = "d6:lengthi1e4:pathl3:oneee";
        let last = "d6:lengthi2e4:pathl3:twoee";
        let entry = |attr: &str, name: &str| {
            let pad = format!("d{attr}6:lengthi4e4:pathl{}:{name}1:0ee", name.len());
            parse(&bundle(&format!("{first}{pad}{last}")))
        };
        for dir in [".____padding_file", ".pad", ".other-padding"] {
            let meta = entry("4:attr1:p", dir)?;
            assert_eq!(meta.files.len(), 2);
            assert_eq!((meta.files[1].id, meta.files[1].offset), (2, 5));
            assert_eq!(meta.total, 7);
            let actual = entry("", dir)?;
            assert_eq!(actual.files.len(), 3);
            assert_eq!(actual.files[1].path, PathBuf::from(dir).join("0"));
            assert_eq!(actual.files[1].size, 4);
            assert!(entry("4:attr2:pl", dir).is_err(), "{dir}");
        }
        for invalid in [
            ".",
            "..",
            "../x",
            ".x\\y",
            #[cfg(windows)]
            ".x:y",
            #[cfg(windows)]
            ".x.",
            ".x\u{202e}y",
            #[cfg(windows)]
            "CON",
        ] {
            assert!(entry("4:attr1:p", invalid).is_err(), "{invalid}");
        }
        Ok(())
    }

    #[test]
    fn rejects_unsafe_components_links_collisions_and_missing_data() {
        for name in [
            "",
            ".",
            "..",
            #[cfg(windows)]
            "CON",
            #[cfg(windows)]
            "a:b",
            "C:\\abs",
            "../file",
            #[cfg(windows)]
            "name.",
            "x\u{202e}png",
        ] {
            let file = format!("d6:lengthi1e4:pathl{}:{name}ee", name.len());
            assert!(parse(&bundle(&file)).is_err(), "{name}");
        }
        for entries in [
            "d4:attr1:l6:lengthi1e4:pathl1:aee",
            "d6:lengthi1e4:pathl1:ae12:symlink pathl1:bee",
            "d6:lengthi1e4:pathl1:aeed6:lengthi1e4:pathl1:aee",
            "d6:lengthi1e4:pathl1:aeed6:lengthi1e4:pathl1:a1:bee",
            "d6:lengthi1e4:pathl1:a1:beed6:lengthi1e4:pathl1:aee",
            "d4:attr1:p6:lengthi1e4:pathl4:.pad1:1ee",
            "d6:lengthi0e4:pathl1:aee",
            "d6:lengthi16385e4:pathl1:aee",
        ] {
            assert!(parse(&bundle(entries)).is_err(), "{entries}");
        }
        for entries in [
            "d6:lengthi1e4:pathl1:aeed6:lengthi1e4:pathl1:Aee",
            "d6:lengthi1e4:pathl1:aeed6:lengthi1e4:pathl1:A1:bee",
            "d6:lengthi1e4:pathl1:A1:beed6:lengthi1e4:pathl1:aee",
        ] {
            assert_eq!(parse(&bundle(entries)).is_ok(), cfg!(unix), "{entries}");
        }
    }

    #[test]
    fn bounds_metadata_before_computing_piece_layout() {
        let regular = bundle("d6:lengthi1e4:pathl1:aee");
        let text = str::from_utf8(&regular).unwrap();
        for invalid in ["i0e", "i1e", "i4294967297e", "i33554433e", "i-1e"] {
            let raw = text.replace("i16384e", invalid);
            // A tiny piece is valid when the piece hashes still exactly cover the data.
            assert_eq!(parse(raw.as_bytes()).is_ok(), invalid == "i1e");
        }
        assert!(parse(&vec![0; MAX_META + 1]).is_err());
        assert!(
            parse(&bundle(&format!(
                "d6:lengthi1e4:pathl{}ee",
                "1:a".repeat(25)
            )))
            .is_err()
        );
        let too_many: String = (0..=MAX_FILES)
            .map(|i| format!("d6:lengthi1e4:pathl5:{i:05}ee"))
            .collect();
        assert!(parse(&bundle(&too_many)).is_err());
        assert!(parse(&[regular.as_slice(), b"junk"].concat()).is_err());
    }

    #[test]
    fn normalizes_both_hash_encodings_and_only_preserves_explicit_trackers() -> Result<()> {
        let bare = format!("magnet:?xt=urn:btih:{HASH}");
        let (url, hash, label) = magnet(&format!(
            "MAGNET:?xt=URN:BTIH:{}",
            BASE32.to_ascii_lowercase()
        ))?;
        assert_eq!(url, bare);
        assert_eq!(hash, HASH);
        assert!(label.starts_with("Torrent "));
        let link = format!(
            "{bare}&dn=..%2FTest+%26+data&tr={LOCAL}&tr={LOCAL}\
                            &tr=udp%3A%2F%2Flocalhost%3A9999%2Fannounce&so=0-999999&xs=file:///ignored"
        );
        let (url, hash, label) = magnet(&link)?;
        assert_eq!(label, "Test & data");
        assert_eq!(hash, HASH);
        assert!(!url.contains("so=") && !url.contains("xs="));
        let parsed = librqbit::Magnet::parse(&url)?;
        assert_eq!(parsed.trackers, [LOCAL, "udp://localhost:9999/announce"]);
        assert_eq!(parsed.name.as_deref(), Some(label.as_str()));
        assert_eq!(magnet(&url)?.0, url);
        let hybrid = format!("magnet:?xt.1=urn:btmh:1220&XT.2=urn:btih:{HASH}");
        assert_eq!(magnet(&hybrid)?.0, bare);
        Ok(())
    }

    #[test]
    fn rejects_ambiguous_or_unsafe_magnets() {
        for xt in [
            "urn:btmh:1220",
            "urn:btih:000",
            "urn:btih:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==",
        ] {
            assert!(magnet(&format!("magnet:?xt={xt}")).is_err());
        }
        for suffix in [
            "&xt=urn:btih:0000000000000000000000000000000000000000",
            "&xt.2=urn:btih:0000000000000000000000000000000000000000",
            "&dn=bad%0Atext",
            "&dn=bad\0text",
            "&tr=file:///local",
            "&tr=udp://no-port",
            "&tr=https://user:pass@tracker.invalid",
            "&tr=http://@tracker.invalid",
            "&tr=udp://tracker.invalid:0",
            "&tr=http:///missing",
            "#bad",
        ] {
            assert!(
                magnet(&format!("magnet:?xt=urn:btih:{HASH}{suffix}")).is_err(),
                "{suffix}"
            );
        }
        assert!(
            magnet(&format!(
                "magnet:?xt=urn:btih:{HASH}&dn={}",
                "x".repeat(MAX_LINK)
            ))
            .is_err()
        );
    }
}
