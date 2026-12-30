//! Small per-user registration files shared by browser and URL setup.
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

pub(crate) fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    let file = match crate::unix_fs::open_regular(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| format!("Cannot inspect {}", path.display()));
        }
    };
    // SAFETY: geteuid has no parameters or side effects.
    ensure!(
        file.metadata()?.uid() == unsafe { libc::geteuid() },
        "The registration belongs to another account"
    );
    let mut bytes = Vec::new();
    const LIMIT: u64 = 4 * 1024 * 1024;
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= LIMIT as usize, "Oversized registration file");
    Ok(Some(bytes))
}

pub(crate) struct Change {
    pub path: PathBuf,
    pub before: Option<Vec<u8>>,
    pub after: Option<Vec<u8>>,
}

fn replace(path: &Path, before: Option<&[u8]>, after: Option<&[u8]>) -> Result<()> {
    if before == after {
        return Ok(());
    }
    let dir = path.parent().context("Missing registration directory")?;
    if after.is_some() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let directory = crate::unix_fs::pin_directory(dir)?;
    let mut pending = None;
    if let Some(bytes) = after {
        let mut file = NamedTempFile::new_in(dir)?;
        file.write_all(bytes)?;
        if before.is_some() {
            let mode = fs::symlink_metadata(path)?.permissions().mode() & 0o666;
            file.as_file()
                .set_permissions(fs::Permissions::from_mode(mode))?;
        }
        file.as_file().sync_all()?;
        pending = Some(file);
    }
    crate::unix_fs::check_path(dir, &directory)?;
    ensure!(
        read(path)?.as_deref() == before,
        "Registration changed during setup"
    );
    match pending {
        Some(file) if before.is_none() => {
            file.persist_noclobber(path)?;
        }
        Some(file) => {
            file.persist(path)?;
        }
        None => fs::remove_file(path)?,
    }
    Ok(())
}

/// Validate the complete plan first. Only roll back files still matching what
/// this operation actually published, preserving another app's later changes.
pub(crate) fn apply(changes: &[Change]) -> Result<()> {
    for (index, change) in changes.iter().enumerate() {
        if let Err(error) = replace(
            &change.path,
            change.before.as_deref(),
            change.after.as_deref(),
        ) {
            for prior in changes[..index].iter().rev() {
                let _ = replace(&prior.path, prior.after.as_deref(), prior.before.as_deref());
            }
            return Err(error).with_context(|| format!("Cannot update {}", change.path.display()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_changes_abort_registration_and_restore_previous_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let old = dir.path().join("old");
        let new = dir.path().join("new");
        let conflict = dir.path().join("conflict");
        fs::write(&old, b"original")?;
        fs::write(&conflict, b"unrelated")?;
        let changes = [
            Change {
                path: old.clone(),
                before: read(&old)?,
                after: Some(b"updated".to_vec()),
            },
            Change {
                path: new.clone(),
                before: None,
                after: Some(b"new".to_vec()),
            },
            Change {
                path: conflict.clone(),
                before: read(&conflict)?,
                after: Some(b"updated".to_vec()),
            },
        ];
        fs::write(&conflict, b"changed elsewhere")?;
        assert!(apply(&changes).is_err());
        assert_eq!(fs::read(&old)?, b"original");
        assert!(!new.exists());
        assert_eq!(fs::read(&conflict)?, b"changed elsewhere");
        Ok(())
    }
}
