//! Protect the queue and short-lived browser / launcher messages for this
//! user. A whole list takes one encryption operation per structural save.
//! Normal UI progress updates do not write, encrypt or decrypt the queue.
use anyhow::Result;
#[cfg(windows)]
use anyhow::{Context, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Serialize, de::DeserializeOwned};
#[cfg(windows)]
use std::{
    io,
    ptr::{null, null_mut},
};
#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    },
};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::{protect, unprotect};

#[cfg(windows)]
fn dpapi(bytes: &[u8], protect: bool) -> Result<Vec<u8>> {
    ensure!(!bytes.is_empty(), "Missing private data");
    let input = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(bytes.len())?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: both calls access the borrowed input only for this synchronous
    // operation and allocate output via LocalAlloc. No machine-wide flag or UI.
    let ok = unsafe {
        if protect {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        }
    };
    if ok == 0 {
        return Err(io::Error::last_os_error())
            .context("Windows could not access Rill data for this account");
    }
    ensure!(!out.pbData.is_null(), "Windows returned empty private data");
    // SAFETY: DPAPI returned cbData initialized bytes. Copy before freeing
    // the OS-owned buffer. No reference outlives the call to LocalFree.
    unsafe {
        let data = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        Ok(data)
    }
}
#[cfg(windows)]
pub fn protect(bytes: &[u8]) -> Result<Vec<u8>> {
    dpapi(bytes, true)
}
#[cfg(windows)]
pub fn unprotect(bytes: &[u8]) -> Result<Vec<u8>> {
    dpapi(bytes, false)
}

pub fn encode<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    Ok(STANDARD.encode(protect(&serde_json::to_vec(value)?)?))
}
pub fn decode<T: DeserializeOwned>(data: &str) -> Result<T> {
    Ok(serde_json::from_slice(&unprotect(
        &STANDARD.decode(data)?,
    )?)?)
}

pub mod jobs {
    use crate::model::{Job, Queue, Recovery, Settings};
    use serde::{Deserialize, Deserializer, Serializer, de, ser};

    pub fn serialize<S: Serializer, T: serde::Serialize>(
        jobs: &[T],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&super::encode(jobs).map_err(ser::Error::custom)?)
    }
    // Keep the successful path at one DPAPI call and one typed deserialization.
    // Only malformed lists need the slower record-by-record salvage pass.
    impl<'de> Deserialize<'de> for Queue {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            #[derive(Deserialize)]
            #[serde(untagged)]
            enum Saved {
                Protected(String),
                Legacy(Vec<serde_json::Value>),
            }
            #[derive(Deserialize)]
            struct DiskQueue {
                settings: serde_json::Value,
                jobs: Saved,
                #[serde(default)]
                cleanup: serde_json::Value,
            }
            let disk = DiskQueue::deserialize(deserializer)?;
            let (settings, adjusted) = Settings::restore(disk.settings);
            let mut recovery = Recovery {
                adjusted,
                ..Recovery::default()
            };
            let jobs = match disk.jobs {
                Saved::Protected(data) => {
                    use base64::Engine;
                    let raw = super::STANDARD.decode(data).map_err(de::Error::custom)?;
                    let bytes = super::unprotect(&raw).map_err(de::Error::custom)?;
                    match serde_json::from_slice::<Vec<Job>>(&bytes) {
                        Ok(records) => records,
                        Err(_) => {
                            let records =
                                serde_json::from_slice(&bytes).map_err(de::Error::custom)?;
                            salvage(records, &mut recovery)
                        }
                    }
                }
                Saved::Legacy(records) => {
                    recovery.legacy = !records.is_empty();
                    salvage(records, &mut recovery)
                }
            };
            // Never act on a plaintext cleanup path. A broken cleanup record
            // must not make a healthy download list inaccessible.
            let cleanup = match disk.cleanup {
                serde_json::Value::Null => Vec::new(),
                serde_json::Value::String(data) if !recovery.legacy => super::decode(&data)
                    .unwrap_or_else(|_| {
                        recovery.cleanup_invalid = true;
                        Vec::new()
                    }),
                _ => {
                    recovery.cleanup_invalid = true;
                    Vec::new()
                }
            };
            Ok(Queue {
                settings,
                jobs,
                cleanup,
                recovery,
            })
        }
    }

    fn salvage(records: Vec<serde_json::Value>, info: &mut Recovery) -> Vec<Job> {
        let count = records.len();
        let jobs: Vec<_> = records
            .into_iter()
            .filter_map(|v| serde_json::from_value(v).ok())
            .collect();
        info.skipped = count - jobs.len();
        jobs
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model::{Add, Queue},
        storage,
    };
    #[test]
    fn round_trip_and_reject_modified_data() -> Result<()> {
        let mut sealed = protect(b"private link")?;
        assert_eq!(unprotect(&sealed)?, b"private link");
        sealed.truncate(sealed.len() / 2);
        assert!(unprotect(&sealed).is_err());
        Ok(())
    }
    #[test]
    fn queue_and_backup_hide_links_and_recover() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let queue_path = temp.path().join("queue.json");
        let mut queue = Queue::default();
        let url = "https://example.org/video.zip?signature=sensitive";
        queue.jobs = Add {
            urls: url.into(),
            ..Default::default()
        }
        .prepare(&queue.settings)?;
        storage::save(&queue_path, &queue)?;
        for file in ["queue.json", "queue.json.bak"] {
            let json = std::fs::read_to_string(temp.path().join(file))?;
            assert!(!json.contains("sensitive") && !json.contains("video.zip"));
        }
        std::fs::write(&queue_path, r#"{"settings":{},"jobs":"broken"}"#)?;
        let loaded: Queue = storage::load(&queue_path)?;
        assert_eq!(loaded.jobs[0].url, url);
        Ok(())
    }
}
