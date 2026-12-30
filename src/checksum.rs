use std::{fmt::Write, io::Read, path::Path};

use anyhow::{Context, Result, ensure};
use ring::digest::{Context as HashContext, SHA256};
use tokio::fs::File;
use tokio_util::sync::CancellationToken;

const BUFFER_SIZE: usize = 256 * 1024;

/// Validate a SHA-256 digest and return its lowercase hexadecimal form.
pub fn normalize(hex: &str) -> Result<String> {
    let hex = hex.trim();
    ensure!(
        hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "SHA-256 checksum must contain exactly 64 hexadecimal characters"
    );
    Ok(hex.to_ascii_lowercase())
}

/// Hash a file one chunk at a time. Dropping the future stops hashing,
/// though Tokio may finish a file operation already in progress.
pub async fn sha256(path: &Path) -> Result<String> {
    let file = File::open(path)
        .await
        .with_context(|| format!("Failed to open {} for hashing", path.display()))?;
    digest(file, path).await
}

pub(crate) async fn digest(file: File, path: &Path) -> Result<String> {
    // Keep the same staged handle. Read and hash on one worker, avoiding a
    // buffer copy and a round trip to the async runtime for every chunk.
    let file = file.into_std().await;
    let cancel = CancellationToken::new();
    let _guard = cancel.clone().drop_guard();
    tokio::task::spawn_blocking(move || digest_reader(file, &cancel))
        .await?
        .with_context(|| format!("Failed to read {} for hashing", path.display()))
}

fn digest_reader(mut file: impl Read, cancel: &CancellationToken) -> std::io::Result<String> {
    let mut hasher = HashContext::new(&SHA256);
    let mut buffer = vec![0; BUFFER_SIZE];

    loop {
        if cancel.is_cancelled() {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        let count = match file.read(&mut buffer) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    let mut hex = String::with_capacity(64);
    for byte in hasher.finish().as_ref() {
        write!(&mut hex, "{byte:02x}").unwrap();
    }
    Ok(hex)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn cancelled_verification_stops_before_another_read() {
        struct StopAfterRead(CancellationToken);
        impl Read for StopAfterRead {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                assert!(!self.0.is_cancelled());
                self.0.cancel();
                Ok(buf.len())
            }
        }
        let token = CancellationToken::new();
        let error = digest_reader(StopAfterRead(token.clone()), &token).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);
    }

    #[test]
    fn normalizes_case_and_surrounding_whitespace() {
        let pasted = format!(" \t{}\r\n", ABC.to_ascii_uppercase());
        assert_eq!(normalize(&pasted).unwrap(), ABC);
    }

    #[test]
    fn rejects_invalid_lengths_and_non_hex_characters() {
        assert!(normalize("").is_err());
        assert!(normalize(&ABC[..63]).is_err());
        assert!(normalize(&format!("{ABC}0")).is_err());
        assert!(normalize(&ABC.replace('a', "g")).is_err());
        assert!(normalize(&ABC.replace('a', " ")).is_err());
        assert!(normalize(&format!("é{}", &ABC[2..])).is_err());
    }

    async fn hash_file(contents: &[u8]) -> Result<String> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("download.bin");
        tokio::fs::write(&path, contents).await?;
        sha256(&path).await
    }

    #[tokio::test]
    async fn matches_known_sha256_digests() -> Result<()> {
        assert_eq!(
            hash_file(b"").await?,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(hash_file(b"abc").await?, ABC);
        Ok(())
    }

    #[tokio::test]
    async fn hashes_multiple_buffers_and_a_partial_tail() -> Result<()> {
        let contents: Vec<u8> = (0..2 * BUFFER_SIZE + 37).map(|i| (i % 251) as u8).collect();
        let expected = format!("{:x}", Sha256::digest(&contents));
        assert_eq!(hash_file(&contents).await?, expected);
        Ok(())
    }
}
