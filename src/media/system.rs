//! Optional, locally installed tools for Unix desktops. Resolve only standard
//! package-manager locations, including on macOS when launched by Finder.
use anyhow::{Result, ensure};
use std::{
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub(super) struct Programs {
    extractor: PathBuf,
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
    pub(super) deno: Option<PathBuf>,
}

fn executable(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    // SAFETY: geteuid reads the effective user ID without any arguments.
    let uid = unsafe { libc::geteuid() };
    meta.is_file()
        && (meta.uid() == 0 || meta.uid() == uid)
        && meta.mode() & 0o002 == 0
        && meta.mode() & 0o111 != 0
}

impl Programs {
    pub(super) fn find() -> Option<Self> {
        let mut roots = vec![];
        if let Some(home) = dirs::home_dir().filter(|p| p.is_absolute()) {
            roots.extend([home.join(".local/bin"), home.join(".deno/bin")]);
        }
        roots.extend(
            [
                "/opt/homebrew/bin",
                "/usr/local/bin",
                "/opt/local/bin",
                "/usr/bin",
            ]
            .map(PathBuf::from),
        );
        Self::in_roots(&roots)
    }

    fn in_roots(roots: &[PathBuf]) -> Option<Self> {
        let find = |name: &str| {
            roots
                .iter()
                .map(|dir| dir.join(name))
                .find(|p| executable(p))
        };
        let ff_dir = roots
            .iter()
            .find(|dir| executable(&dir.join("ffmpeg")) && executable(&dir.join("ffprobe")))?;
        Some(Self {
            extractor: find("yt-dlp")?,
            ffmpeg: ff_dir.join("ffmpeg"),
            ffprobe: ff_dir.join("ffprobe"),
            deno: find("deno"),
        })
    }

    pub(super) fn path(&self, name: &str) -> &Path {
        match name {
            "yt-dlp.exe" => &self.extractor,
            "ffmpeg.exe" => &self.ffmpeg,
            "ffprobe.exe" => &self.ffprobe,
            _ => unreachable!("unknown Rill media helper"),
        }
    }

    pub(super) fn verify(&self) -> Result<()> {
        for path in [&self.extractor, &self.ffmpeg, &self.ffprobe]
            .into_iter()
            .chain(&self.deno)
        {
            ensure!(
                executable(path),
                "Media tools changed. Check your yt-dlp, FFmpeg and Deno installations."
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn system_tools_are_optional_and_must_share_an_ffmpeg_directory() -> Result<()> {
        let a = tempfile::tempdir()?;
        let b = tempfile::tempdir()?;
        let roots = [a.path().to_owned(), b.path().to_owned()];
        let program = |root: &Path, name: &str| -> Result<()> {
            let path = root.join(name);
            fs::write(&path, b"test")?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
            Ok(())
        };
        program(a.path(), "yt-dlp")?;
        program(a.path(), "ffprobe")?;
        program(b.path(), "ffmpeg")?;
        assert!(Programs::in_roots(&roots).is_none());
        program(b.path(), "ffprobe")?;
        let found = Programs::in_roots(&roots).unwrap();
        assert!(found.deno.is_none());
        assert_eq!(found.path("ffprobe.exe"), b.path().join("ffprobe"));
        found.verify()?;
        fs::set_permissions(a.path().join("yt-dlp"), fs::Permissions::from_mode(0o777))?;
        assert!(found.verify().is_err());
        assert!(Programs::in_roots(&roots).is_none());
        Ok(())
    }
}
