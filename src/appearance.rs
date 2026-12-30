//! Browser-facing color settings. The native host never has to load a queue,
//! start the desktop or expose a saved directory just to color a button.
use crate::{model::Settings, storage};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, fs::File, io::Read, path::Path};

const FILE: &str = "appearance.json";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Appearance {
    theme: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    palette: BTreeMap<String, String>,
}

// Only a saved custom theme needs the fourteen color values. Switching to a
// preset never copies a user's inactive custom palette to their browser.
fn project(s: &Settings) -> Option<Appearance> {
    s.theme_colors(false)?;
    let palette = if s.theme == "custom" {
        if !s.valid_palette() {
            return None;
        }
        s.palette.clone()
    } else {
        BTreeMap::new()
    };
    Some(Appearance {
        theme: s.theme.clone(),
        palette,
    })
}

fn load(path: &Path) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(1025)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= 1024).then_some(bytes)
}

pub(crate) fn publish(queue: &Path, settings: &Settings) {
    let path = queue.with_file_name(FILE);
    let Some(snapshot) = project(settings) else {
        return;
    };
    if let Ok(bytes) = serde_json::to_vec(&snapshot)
        && load(&path).as_ref() != Some(&bytes)
    {
        // A browser preference must never prevent a queue save or a launch.
        let _ = storage::write_atomic(&path, &bytes);
    }
}

fn system_light() -> bool {
    #[cfg(windows)]
    {
        winreg::HKCU
            .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
            .and_then(|k| k.get_value::<u32, _>("AppsUseLightTheme"))
            .is_ok_and(|value| value != 0)
    }
    #[cfg(target_os = "macos")]
    {
        use objc2_foundation::{NSString, NSUserDefaults};
        !NSUserDefaults::standardUserDefaults()
            .stringForKey(&NSString::from_str("AppleInterfaceStyle"))
            .is_some_and(|mode| mode.to_string().eq_ignore_ascii_case("dark"))
    }
    #[cfg(target_os = "linux")]
    {
        use gtk::gio::{self, prelude::*};
        // The browser bridge may run without a display. Reading GSettings
        // does not initialize GTK and checking the schema first avoids a
        // fatal error on desktops without the GNOME settings schemas.
        let Some(schema) = gio::SettingsSchemaSource::default()
            .and_then(|source| source.lookup("org.gnome.desktop.interface", true))
        else {
            return true;
        };
        let settings = gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None);
        if schema.has_key("color-scheme") {
            match settings.string("color-scheme").as_str() {
                "prefer-dark" => return false,
                "prefer-light" => return true,
                _ => {}
            }
        }
        !schema.has_key("gtk-theme")
            || !settings
                .string("gtk-theme")
                .to_ascii_lowercase()
                .contains("dark")
    }
}

pub fn for_browser(root: &Path) -> Option<Value> {
    let snapshot: Appearance = serde_json::from_slice(&load(&root.join(FILE))?).ok()?;
    let mut valid = project(&Settings {
        theme: snapshot.theme,
        palette: snapshot.palette,
        ..Settings::default()
    })?;
    if valid.theme == "system" {
        valid.theme = if system_light() { "light" } else { "dark" }.into();
    }
    serde_json::to_value(valid).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn browser_only_receives_the_active_colors() {
        let dir = tempfile::tempdir().unwrap();
        let queue = dir.path().join("queue.json");
        let mut s = Settings {
            theme: "ember".into(),
            folder: dir.path().join("private-folder"),
            ..Settings::default()
        };
        assert_eq!(for_browser(dir.path()), None);
        s.palette.insert("accent".into(), "#aabbcc".into());
        publish(&queue, &s);
        assert_eq!(for_browser(dir.path()), Some(json!({"theme":"ember"})));
        s.theme = "custom".into();
        for key in crate::model::PALETTE_KEYS {
            s.palette.insert(key.into(), "#8811aa".into());
        }
        publish(&queue, &s);
        assert_eq!(
            for_browser(dir.path()),
            Some(json!({"theme":"custom", "palette":s.palette}))
        );
        assert!(!queue.exists());
        s.theme = "system".into();
        publish(&queue, &s);
        let mode = for_browser(dir.path()).unwrap();
        assert!(matches!(mode["theme"].as_str(), Some("dark" | "light")));
        assert!(mode.get("palette").is_none());
    }

    #[test]
    fn invalid_or_unexpected_values_do_not_cross_the_bridge() {
        let dir = tempfile::tempdir().unwrap();
        for text in [
            r##"{"theme":"custom","palette":{"base":"#000000"}}"##,
            r#"{"theme":"dark","folder":"private"}"#,
            r#"{"theme":"url(file:///example)"}"#,
            r#"{"theme":"paper""#,
            &" ".repeat(1200),
        ] {
            fs::write(dir.path().join(FILE), text).unwrap();
            assert!(for_browser(dir.path()).is_none());
        }
    }
}
