//! Conservative Metalink/HTTP subset. Advertised URLs stay in memory. Only
//! whole-representation digests apply to a 206; Content-Digest is for the
//! one-byte body. Discovery also requires the user's independent SHA-256.
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{
    Url,
    header::{HeaderMap, LINK},
};

#[derive(Clone, Debug)]
pub(crate) struct Copies {
    pub sha256: String,
    pub urls: Vec<String>,
}

fn digest(headers: &HeaderMap) -> Option<String> {
    let mut found = None;
    for name in ["repr-digest", "digest"] {
        for field in headers.get_all(name) {
            for entry in field.to_str().ok()?.split(',') {
                let (kind, encoded) = entry.trim().split_once('=')?;
                if !kind.trim().eq_ignore_ascii_case("sha-256") {
                    continue;
                }
                let mut encoded = encoded.trim();
                if name == "repr-digest" {
                    encoded = encoded.strip_prefix(':')?.strip_suffix(':')?;
                }
                let bytes: [u8; 32] = STANDARD.decode(encoded).ok()?.try_into().ok()?;
                if found.replace(bytes).is_some_and(|first| first != bytes) {
                    return None;
                }
            }
        }
    }
    Some(found?.iter().map(|b| format!("{b:02x}")).collect())
}

fn duplicate(base: &Url, link: &str) -> Option<(u32, String)> {
    let (target, params) = link.trim().strip_prefix('<')?.split_once('>')?;
    if target.is_empty() || target.contains(['<', '>', '\\', '"', ' ', '?', '#', '@']) {
        return None;
    }
    let mut relation = false;
    let mut priority = u32::MAX;
    // Only unambiguous parameters, no alternate context (anchor) or recursion.
    for param in params.trim().strip_prefix(';')?.split(';') {
        let param = param.trim();
        if param.eq_ignore_ascii_case("pref") {
            continue;
        }
        let (name, value) = param.split_once('=')?;
        let value = value.trim();
        let value = if value.starts_with('"') {
            value.strip_prefix('"')?.strip_suffix('"')?
        } else {
            value
        };
        if name.trim().eq_ignore_ascii_case("rel")
            && !relation
            && value.eq_ignore_ascii_case("duplicate")
        {
            relation = true;
        } else if name.trim().eq_ignore_ascii_case("pri") {
            priority = value.parse().ok()?;
        } else if !name.trim().eq_ignore_ascii_case("geo")
            || !value.bytes().all(|b| b.is_ascii_alphabetic())
        {
            return None;
        }
    }
    let copy = base.join(target).ok()?;
    let filename = base.path().rsplit('/').next()?;
    (relation
        && copy != *base
        && copy.origin() == base.origin()
        && !filename.is_empty()
        && copy.path().rsplit('/').next() == Some(filename)
        && copy.username().is_empty()
        && copy.password().is_none()
        && copy.query().is_none()
        && copy.fragment().is_none()
        && copy.as_str().len() <= crate::links::MAX_LINK_BYTES)
        .then(|| (priority, copy.into()))
}

pub(super) fn read(base: &Url, headers: &HeaderMap) -> Option<Copies> {
    if !headers.contains_key(LINK)
        || base.scheme() != "https"
        || base.query().is_some()
        || !base.username().is_empty()
        || base.password().is_some()
    {
        return None;
    }
    let sha256 = digest(headers)?;
    let mut copies = Vec::new();
    // Reject ambiguous fields instead of treating a quoted comma as another URL.
    for field in headers.get_all(LINK).iter().take(16) {
        let value = field.to_str().ok()?;
        if value.len() > 8192 || value.contains('\\') {
            continue;
        }
        let mut quoted = false;
        let mut uri = false;
        let fields = value.split(|c| {
            match c {
                '"' if !uri => quoted = !quoted,
                '<' if !quoted => uri = true,
                '>' if !quoted => uri = false,
                ',' if !quoted && !uri => return true,
                _ => {}
            }
            false
        });
        for entry in fields.take(16) {
            if let Some(copy) = duplicate(base, entry) {
                copies.push(copy);
            }
        }
    }
    copies.sort_by_key(|c| c.0);
    let mut urls = Vec::new();
    for (_, url) in copies {
        if !urls.contains(&url) {
            urls.push(url);
        }
        if urls.len() == 4 {
            break;
        }
    }
    (!urls.is_empty()).then_some(Copies { sha256, urls })
}

#[cfg(test)]
mod tests {
    use super::*;
    const BASE: &str = "https://files.test/download/setup.bin";

    fn response(link: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(LINK, link.parse().unwrap());
        h.insert(
            "repr-digest",
            format!("sha-256=:{}:", STANDARD.encode([0x3a; 32]))
                .parse()
                .unwrap(),
        );
        h
    }

    #[test]
    fn same_origin_duplicates_are_ordered_unique_and_digest_bound() {
        let mut h = response(
            r#"</b/setup.bin>; rel=duplicate; pri=4, </a/setup.bin>; rel="duplicate"; pri=1"#,
        );
        h.append(
            LINK,
            r#"<https://files.test/a/setup.bin>; rel=duplicate"#
                .parse()
                .unwrap(),
        );
        let base = Url::parse(BASE).unwrap();
        let result = read(&base, &h).unwrap();
        assert_eq!(result.sha256, "3a".repeat(32));
        assert_eq!(
            result.urls,
            [
                "https://files.test/a/setup.bin",
                "https://files.test/b/setup.bin"
            ]
        );
        h.insert(
            "digest",
            format!("SHA-256={}", STANDARD.encode([0x44; 32]))
                .parse()
                .unwrap(),
        );
        assert!(read(&base, &h).is_none());
        h.remove("repr-digest");
        assert_eq!(read(&base, &h).unwrap().sha256, "44".repeat(32));
        h.remove("digest");
        h.insert(
            "content-digest",
            format!("sha-256=:{}:", STANDARD.encode([0x44; 32]))
                .parse()
                .unwrap(),
        );
        assert!(read(&base, &h).is_none());
    }

    #[test]
    fn only_unambiguous_public_sibling_files_are_eligible() {
        let base = Url::parse(BASE).unwrap();
        for link in [
            "<http://files.test/a/setup.bin>; rel=duplicate",
            "<https://mirror.test/a/setup.bin>; rel=duplicate",
            "<https://user@files.test/a/setup.bin>; rel=duplicate",
            "<//files.test:444/a/setup.bin>; rel=duplicate",
            "</a/setup.bin?token=1>; rel=duplicate",
            "</a/other.bin>; rel=duplicate",
            "</a/setup.bin>; rel=canonical",
            "</a/setup.bin>; rel=duplicate; anchor=/other",
            r#"</a/setup.bin>; title="a, </b/setup.bin>; rel=duplicate, end""#,
            "</download/setup.bin>; rel=duplicate",
        ] {
            assert!(read(&base, &response(link)).is_none(), "{link}");
        }
        let h = response("</a/setup.bin>; rel=duplicate");
        assert!(read(&Url::parse(&format!("{BASE}?token=1")).unwrap(), &h).is_none());
        assert!(read(&Url::parse("http://files.test/setup.bin").unwrap(), &h).is_none());
    }
}
