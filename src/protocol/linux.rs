//! Install a dedicated per-user handler so uninstalling it never removes or
//! rewrites the normal app launcher supplied by a package manager.
use crate::registration::user_file::{Change, apply, read};
use anyhow::{Context, Result, ensure};
use gtk::gio::{AppInfo, prelude::AppInfoExt};
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use std::path::{Path, PathBuf};

const NAME: &str = "app.rill.downloads.protocol.desktop";
const MIME: &str = "x-scheme-handler/rill";
const DEFAULT: &str = "[Default Applications]";
const ADDED: &str = "[Added Associations]";
const MARKER: &str = "X-Rill-Executable=";

fn desktop(exe: &Path) -> Result<Vec<u8>> {
    let path = exe
        .to_str()
        .context("Rill's executable path is not valid Unicode")?;
    ensure!(
        exe.is_absolute()
            && exe.file_name().is_some()
            && !path.contains('=')
            && !path.chars().any(char::is_control),
        "Rill needs an absolute executable path suitable for a desktop launcher"
    );
    // Desktop Entry applies string unescaping before unquoting Exec. Keep
    // the path a single argument, with one separately supplied URL field.
    let mut quoted = String::new();
    for c in path.chars() {
        match c {
            '"' | '$' | '\x60' | '\\' => quoted.push('\\'),
            '%' => quoted.push('%'),
            _ => {}
        }
        quoted.push(c);
    }
    let command = quoted.replace('\\', "\\\\");
    let marker = utf8_percent_encode(path, NON_ALPHANUMERIC);
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=Rill\nNoDisplay=true\nTerminal=false\nExec=\"{command}\" --link %u\nMimeType={MIME};\n{MARKER}{marker}\n"
    ).into_bytes())
}

fn owned(bytes: &[u8]) -> bool {
    let Some(value) = std::str::from_utf8(bytes)
        .ok()
        .and_then(|s| s.lines().last()?.strip_prefix(MARKER))
    else {
        return false;
    };
    percent_decode_str(value)
        .decode_utf8()
        .is_ok_and(|s| desktop(Path::new(s.as_ref())).is_ok_and(|ours| ours == bytes))
}

// Preserve other settings and comments verbatim, including applications
// added to this scheme after Rill. Don't replace a conflicting default.
fn association(input: &str, group: &str, enable: bool) -> Result<String> {
    let newline = if input.contains("\r\n") { "\r\n" } else { "\n" };
    let mut output = String::new();
    let mut inside = false;
    let mut insertion = None;
    let mut found = false;
    for line in input.split_inclusive('\n') {
        let text = line.trim();
        if text.starts_with('[') && text.ends_with(']') {
            inside = text == group;
            if inside {
                ensure!(insertion.is_none(), "Duplicate {group} in mimeapps.list");
                insertion = Some(output.len() + line.len());
            }
        }
        if inside
            && let Some((key, list)) = text.split_once('=')
            && key.trim() == MIME
        {
            ensure!(!found, "Duplicate Rill link setting in mimeapps.list");
            found = true;
            let apps = list
                .split(';')
                .map(str::trim)
                .filter(|a| !a.is_empty())
                .collect::<Vec<_>>();
            if enable {
                ensure!(
                    group != DEFAULT || apps.first().is_none_or(|id| *id == NAME),
                    "Another application already handles Rill links"
                );
                if !apps.contains(&NAME) {
                    output.push_str(&format!("{MIME}={NAME};{list}{newline}"));
                    continue;
                }
            } else if apps.contains(&NAME) {
                let rest = apps
                    .into_iter()
                    .filter(|id| *id != NAME)
                    .collect::<Vec<_>>();
                if !rest.is_empty() {
                    output.push_str(&format!("{MIME}={};{newline}", rest.join(";")));
                }
                continue;
            }
        }
        output.push_str(line);
    }
    if enable && !found {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push_str(newline);
        }
        let position = match insertion {
            None => {
                output.push_str(group);
                output.push_str(newline);
                output.len()
            }
            Some(index) if index == input.len() => output.len(),
            Some(index) => index,
        };
        output.insert_str(position, &format!("{MIME}={NAME};{newline}"));
    }
    Ok(output)
}

fn settings(before: Option<&[u8]>, enable: bool) -> Result<Option<Vec<u8>>> {
    let existing = std::str::from_utf8(before.unwrap_or_default())?;
    // Only remove the preferences file if its entire content is the pair
    // of entries we create for an otherwise unconfigured account.
    if !enable
        && (before.is_none()
            || existing == format!("{DEFAULT}\n{MIME}={NAME};\n{ADDED}\n{MIME}={NAME};\n"))
    {
        return Ok(None);
    }
    let default = association(existing, DEFAULT, enable)?;
    let mut updated = association(&default, ADDED, enable)?;
    if enable {
        // A previous removal through desktop settings can leave a stale
        // exclusion, which takes precedence over a new association.
        updated = association(&updated, "[Removed Associations]", false)?;
    }
    Ok(Some(updated.into_bytes()))
}

struct Handler {
    exe: PathBuf,
    launcher: PathBuf,
    prefs: PathBuf,
}

impl Handler {
    fn current() -> Result<Self> {
        let data = dirs::data_dir().context("Missing user application directory")?;
        let config = dirs::config_dir().context("Missing user settings directory")?;
        ensure!(
            data.is_absolute() && config.is_absolute(),
            "Expected absolute settings paths"
        );
        Ok(Self {
            exe: std::env::current_exe()?,
            launcher: data.join("applications").join(NAME),
            prefs: config.join("mimeapps.list"),
        })
    }

    fn installed(&self) -> Result<bool> {
        let current = read(&self.prefs)?;
        Ok(read(&self.launcher)? == Some(desktop(&self.exe)?)
            && current == settings(current.as_deref(), true)?)
    }

    fn configure(&self, enable: bool) -> Result<()> {
        let launcher = read(&self.launcher)?;
        ensure!(
            launcher.as_deref().is_none_or(owned),
            "The existing Rill link launcher belongs to another application"
        );
        let prefs = read(&self.prefs)?;
        let mut changes = [
            Change {
                path: self.launcher.clone(),
                after: enable.then(|| desktop(&self.exe)).transpose()?,
                before: launcher,
            },
            Change {
                path: self.prefs.clone(),
                after: settings(prefs.as_deref(), enable)?,
                before: prefs,
            },
        ];
        if !enable {
            changes.reverse();
        }
        apply(&changes)
    }
}

pub fn enabled() -> bool {
    Handler::current()
        .and_then(|h| h.installed())
        .unwrap_or(false)
}

pub fn set_enabled(enable: bool) -> Result<()> {
    // Also respect machine-wide and desktop-specific defaults visible to
    // this session, without asking a helper to modify global preferences.
    if enable && let Some(app) = AppInfo::default_for_uri_scheme("rill") {
        ensure!(
            app.id().as_deref() == Some(NAME),
            "Another application already handles Rill links"
        );
    }
    Handler::current()?.configure(enable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn quoting_and_ownership_are_bound_to_the_complete_launcher() -> Result<()> {
        let exe = "/opt/My Path & $apps/\"100%\"/Rill";
        let entry = desktop(Path::new(exe))?;
        let text = std::str::from_utf8(&entry)?;
        let parsed = gtk::glib::KeyFile::new();
        parsed.load_from_data(text, gtk::glib::KeyFileFlags::NONE)?;
        let command = parsed.string("Desktop Entry", "Exec")?.replace("%%", "%");
        assert_eq!(gtk::glib::shell_parse_argv(command)?, [exe, "--link", "%u"]);
        assert!(owned(&entry));
        assert!(!owned(text.replace("--link", "--other").as_bytes()));
        assert!(desktop(Path::new("/opt/Rill\nextra")).is_err());
        assert!(desktop(Path::new("Rill")).is_err());
        Ok(())
    }

    #[test]
    fn restores_a_removed_association_without_discarding_other_apps() -> Result<()> {
        let original = format!(
            "[Removed Associations]\n{MIME}={NAME};other.desktop;\n{ADDED}\n{MIME}=fallback.desktop;\n{DEFAULT}"
        );
        let active = settings(Some(original.as_bytes()), true)?.unwrap();
        let active = std::str::from_utf8(&active)?;
        assert!(active.contains(&format!("[Removed Associations]\n{MIME}=other.desktop;\n")));
        assert!(active.contains(&format!("{ADDED}\n{MIME}={NAME};fallback.desktop;\n")));
        assert!(active.ends_with(&format!("{DEFAULT}\n{MIME}={NAME};\n")));
        let disabled = settings(Some(active.as_bytes()), false)?.unwrap();
        let disabled = std::str::from_utf8(&disabled)?;
        assert!(disabled.contains("other.desktop;") && disabled.contains("fallback.desktop;"));
        assert!(!disabled.contains(NAME));
        Ok(())
    }

    #[test]
    fn install_move_and_uninstall_preserve_other_defaults() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut handler = Handler {
            exe: tmp.path().join("a path/Rill"),
            launcher: tmp.path().join("apps").join(NAME),
            prefs: tmp.path().join("cfg/mimeapps.list"),
        };
        assert!(!handler.installed()?);
        handler.configure(true)?;
        assert!(handler.installed()?);
        handler.configure(false)?;
        assert!(!handler.launcher.exists() && !handler.prefs.exists());
        let previous = b"[Default Applications]\r\n# browser\r\nx-scheme-handler/https=browser.desktop;\r\n[Added Associations]\r\ntext/plain=editor.desktop;\r\n";
        fs::write(&handler.prefs, previous)?;
        handler.configure(true)?;
        handler.configure(true)?;
        handler.exe = tmp.path().join("moved/Rill");
        assert!(!handler.installed()?);
        handler.configure(true)?;
        assert!(handler.installed()?);
        handler.configure(false)?;
        assert_eq!(fs::read(&handler.prefs)?, previous);
        fs::write(
            &handler.prefs,
            format!("{DEFAULT}\n{MIME}=other.desktop;\n"),
        )?;
        assert!(handler.configure(true).is_err());
        assert!(!handler.launcher.exists());
        fs::write(&handler.launcher, b"other")?;
        assert!(handler.configure(false).is_err());
        assert_eq!(fs::read(&handler.launcher)?, b"other");
        Ok(())
    }
}
