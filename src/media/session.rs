//! Opt-in YouTube sign-in. The browser extension sends this site's cookies
//! only after the user enables it. They stay on this computer, protected for
//! this account, and reach the extractor through a private, short-lived file.
use crate::privacy;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const FILE: &str = "browser-session";
const MAX_COOKIES: usize = 200;
const MAX_AGE: u64 = 30 * 24 * 60 * 60;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Cookie {
    domain: String,
    name: String,
    value: String,
    path: String,
    secure: bool,
    #[serde(default)]
    http_only: bool,
    #[serde(default)]
    host_only: bool,
    /// Seconds since the Unix epoch. Zero marks a browser-session cookie.
    #[serde(default)]
    expires: u64,
}

// Request derives Debug. Never print a name or a value.
impl fmt::Debug for Cookie {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Cookie")
    }
}

impl Cookie {
    fn host(&self) -> &str {
        self.domain.strip_prefix('.').unwrap_or(&self.domain)
    }

    // Each field becomes one tab-separated column of a single line.
    fn valid(&self) -> bool {
        let plain = |text: &str, max: usize| {
            text.len() <= max && !text.chars().any(|c| c.is_control() || c == '\u{2028}')
        };
        let host = self.host();
        (host == "youtube.com" || host.ends_with(".youtube.com"))
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
            && !self.name.is_empty()
            && plain(&self.name, 256)
            && !self.name.contains(char::is_whitespace)
            && plain(&self.value, 4096)
            && self.path.starts_with('/')
            && plain(&self.path, 1024)
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Only YouTube pages may carry or use a session.
pub fn site(url: &str) -> bool {
    let Ok(url) = url::Url::parse(url) else {
        return false;
    };
    url.scheme() == "https"
        && matches!(
            url.host_str().unwrap_or_default(),
            "youtube.com"
                | "www.youtube.com"
                | "m.youtube.com"
                | "music.youtube.com"
                | "youtube-nocookie.com"
                | "www.youtube-nocookie.com"
                | "youtu.be"
                | "www.youtu.be"
        )
}

/// Drop anything that is not a well-formed YouTube cookie for a YouTube page.
pub(crate) fn clean(url: &str, session: &mut Option<Vec<Cookie>>) {
    let Some(cookies) = session else { return };
    if !site(url) {
        *session = None;
        return;
    }
    cookies.retain(Cookie::valid);
    cookies.truncate(MAX_COOKIES);
    if cookies.is_empty() {
        *session = None;
    }
}

#[derive(Serialize, Deserialize)]
struct Saved {
    saved: u64,
    cookies: Vec<Cookie>,
}

pub fn save(root: &Path, cookies: &[Cookie]) -> Result<()> {
    let sealed = privacy::encode(&Saved {
        saved: now(),
        cookies: cookies.to_vec(),
    })?;
    std::fs::create_dir_all(root)?;
    let staged = root.join(format!("{FILE}.{}.tmp", uuid::Uuid::new_v4().simple()));
    let written =
        std::fs::write(&staged, sealed).and_then(|()| std::fs::rename(&staged, root.join(FILE)));
    if written.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    written.context("Cannot save the browser sign-in")
}

pub fn forget(root: &Path) -> Result<()> {
    match std::fs::remove_file(root.join(FILE)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

pub fn present(root: &Path) -> bool {
    load(root).is_some()
}

fn load(root: &Path) -> Option<Vec<Cookie>> {
    let data = std::fs::read_to_string(root.join(FILE)).ok()?;
    let saved: Saved = privacy::decode(data.trim()).ok()?;
    let time = now();
    if time.saturating_sub(saved.saved) > MAX_AGE {
        let _ = forget(root);
        return None;
    }
    let cookies: Vec<_> = saved
        .cookies
        .into_iter()
        .filter(|c| c.valid() && (c.expires == 0 || c.expires > time))
        .take(MAX_COOKIES)
        .collect();
    (!cookies.is_empty()).then_some(cookies)
}

fn netscape(cookies: &[Cookie]) -> String {
    let flag = |on: bool| if on { "TRUE" } else { "FALSE" };
    let mut out = String::from("# Netscape HTTP Cookie File\n");
    for c in cookies {
        if c.http_only {
            out.push_str("#HttpOnly_");
        }
        if !c.host_only {
            out.push('.');
        }
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            c.host(),
            flag(!c.host_only),
            c.path,
            flag(c.secure),
            c.expires,
            c.name,
            c.value
        ));
    }
    out
}

/// A private folder holding one cookie file. Dropping it removes both, also
/// when a timeout, pause or cancellation drops the media run.
pub(super) struct Jar {
    _dir: tempfile::TempDir,
    pub path: PathBuf,
}

impl Jar {
    fn write(cookies: &[Cookie]) -> Result<Self> {
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let dir = builder.prefix("rill-session-").rand_bytes(12).tempdir()?;
        let path = dir.path().join("cookies.txt");
        std::fs::write(&path, netscape(cookies))?;
        Ok(Self { _dir: dir, path })
    }

    /// The saved sign-in for a YouTube page, if the user provided one. A
    /// missing or unreadable session never blocks a public download.
    pub fn for_url(url: &str) -> Option<Self> {
        if cfg!(test) || !site(url) {
            return None;
        }
        let cookies = load(&crate::app_dir().ok()?)?;
        Self::write(&cookies).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookie(domain: &str, name: &str, value: &str) -> Cookie {
        Cookie {
            domain: domain.into(),
            name: name.into(),
            value: value.into(),
            path: "/".into(),
            secure: true,
            http_only: false,
            host_only: false,
            expires: 0,
        }
    }

    #[test]
    fn only_wellformed_youtube_cookies_survive_for_youtube_pages() {
        let page = "https://www.youtube.com/watch?v=abCD12_34-x";
        let mut session = Some(vec![
            cookie(".youtube.com", "SID", "a b"),
            cookie("www.youtube.com", "PREF", ""),
            cookie(".google.com", "SID", "x"),
            cookie(".notyoutube.com", "SID", "x"),
            cookie("youtube.com.evil.test", "SID", "x"),
            cookie(".youtube.com", "A\tB", "x"),
            cookie(".youtube.com", "A", "x\nwww.youtube.com\tFALSE"),
            cookie(".youtube.com", "", "x"),
        ]);
        clean(page, &mut session);
        let names: Vec<_> = session.unwrap().into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["SID", "PREF"]);

        for other in [
            "https://x.com/a/status/1",
            "http://www.youtube.com/watch?v=abCD12_34-x",
            "u",
        ] {
            let mut session = Some(vec![cookie(".youtube.com", "SID", "x")]);
            clean(other, &mut session);
            assert!(session.is_none());
        }
        let mut empty = Some(vec![cookie(".example.org", "SID", "x")]);
        clean(page, &mut empty);
        assert!(empty.is_none());
    }

    #[test]
    fn saved_session_is_sealed_expires_and_can_be_forgotten() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut stale = cookie(".youtube.com", "OLD", "gone");
        stale.expires = 1;
        save(
            temp.path(),
            &[cookie(".youtube.com", "SID", "secret-value"), stale],
        )?;
        let disk = std::fs::read_to_string(temp.path().join(FILE))?;
        assert!(!disk.contains("secret-value") && !disk.contains("SID"));
        let loaded = load(temp.path()).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].value, "secret-value");
        assert_eq!(format!("{loaded:?}"), "[Cookie]");
        forget(temp.path())?;
        forget(temp.path())?;
        assert!(!present(temp.path()));
        Ok(())
    }

    #[test]
    fn cookie_file_uses_one_line_per_cookie_and_is_removed_on_drop() -> Result<()> {
        let mut host = cookie("www.youtube.com", "PREF", "f=1");
        host.host_only = true;
        host.secure = false;
        let mut login = cookie(".youtube.com", "LOGIN_INFO", "v");
        login.http_only = true;
        login.expires = 4102444800;
        let jar = Jar::write(&[host, login])?;
        assert_eq!(
            std::fs::read_to_string(&jar.path)?,
            "# Netscape HTTP Cookie File\n\
             www.youtube.com\tFALSE\t/\tFALSE\t0\tPREF\tf=1\n\
             #HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t4102444800\tLOGIN_INFO\tv\n"
        );
        let path = jar.path.clone();
        drop(jar);
        assert!(!path.exists());
        Ok(())
    }
}
