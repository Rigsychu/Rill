//! Unix uses a per-profile AES-GCM key. It is separate from the encrypted
//! queue and IPC messages. This protects copied queue files, not an account
//! whose owner can also read the private key.
use anyhow::{Context, Result, ensure};
use aws_lc_rs::{
    aead::{AES_256_GCM, Aad, NONCE_LEN, Nonce, RandomizedNonceKey},
    rand,
};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};

const FORMAT: &[u8] = b"Rill\x01";
const INVALID: &str = "Cannot open private Rill data with this profile";

#[cfg(not(test))]
fn profile() -> Result<PathBuf> {
    crate::app_dir()
}

#[cfg(test)]
fn profile() -> Result<PathBuf> {
    static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    Ok(DIR
        .get_or_init(|| tempfile::tempdir().unwrap())
        .path()
        .to_owned())
}

fn key(dir: &Path, create: bool) -> Result<RandomizedNonceKey> {
    let path = dir.join("queue.key");
    let mut raw = [0; 32];
    if create && !path.try_exists()? {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        rand::fill(&mut raw).map_err(|_| anyhow::anyhow!("Could not create Rill's data key"))?;
        temp.write_all(&raw)?;
        temp.as_file().sync_all()?;
        // A browser launch can race desktop setup. The first complete key
        // wins. Neither process may replace it or see a partial write.
        match crate::unix_fs::move_new(temp.path(), &path) {
            Ok(()) => fs::File::open(dir)?.sync_all()?,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(err) => return Err(err.into()),
        }
    }
    let mut file = crate::unix_fs::open_regular(&path).context(INVALID)?;
    let meta = file.metadata()?;
    // SAFETY: geteuid has no arguments and is always defined for this process.
    ensure!(
        meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0 && meta.len() == 32,
        "Rill's data key must be a private file owned by this user"
    );
    file.read_exact(&mut raw)?;
    RandomizedNonceKey::new(&AES_256_GCM, &raw).map_err(|_| anyhow::anyhow!(INVALID))
}

pub fn protect(bytes: &[u8]) -> Result<Vec<u8>> {
    ensure!(!bytes.is_empty(), "Missing private data");
    let mut data = bytes.to_vec();
    let nonce = key(&profile()?, true)?
        .seal_in_place_append_tag(Aad::from(FORMAT), &mut data)
        .map_err(|_| anyhow::anyhow!("Cannot save private Rill data"))?;
    data.extend_from_slice(nonce.as_ref());
    Ok(data)
}

pub fn unprotect(bytes: &[u8]) -> Result<Vec<u8>> {
    let split = bytes.len().checked_sub(NONCE_LEN).context(INVALID)?;
    let (data, nonce) = bytes.split_at(split);
    let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| anyhow::anyhow!(INVALID))?;
    let mut data = data.to_vec();
    let len = key(&profile()?, false)?
        .open_in_place(nonce, Aad::from(FORMAT), &mut data)
        .map_err(|_| anyhow::anyhow!(INVALID))?
        .len();
    data.truncate(len);
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_initialization_uses_one_private_key() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        let outputs = std::thread::scope(|scope| {
            let tasks: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        let mut data = b"queue".to_vec();
                        let nonce = key(dir, true)
                            .unwrap()
                            .seal_in_place_append_tag(Aad::from(FORMAT), &mut data)
                            .unwrap();
                        (nonce, data)
                    })
                })
                .collect();
            tasks
                .into_iter()
                .map(|t| t.join().unwrap())
                .collect::<Vec<_>>()
        });
        let current = key(dir, false)?;
        for (nonce, mut data) in outputs {
            assert_eq!(
                current
                    .open_in_place(nonce, Aad::from(FORMAT), &mut data)
                    .unwrap(),
                b"queue"
            );
        }
        assert_eq!(fs::read_dir(dir)?.count(), 1);
        Ok(())
    }

    #[test]
    fn reading_never_generates_a_replacement_key() -> Result<()> {
        let dir = tempfile::tempdir()?;
        assert!(key(dir.path(), false).is_err());
        assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        Ok(())
    }
}
