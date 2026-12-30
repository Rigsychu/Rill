use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use fs2::FileExt;
use uuid::Uuid;

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

const MAX_LINK_BYTES: usize = 16 * 1024;
const MAX_AGE: Duration = Duration::from_secs(5 * 60);

/// A bridge status check must never contend with a background launch.
/// On Windows, fs2 locks the entire byte range, even on an empty file.
/// Reading one byte through another handle distinguishes that lock from EOF
/// without briefly taking ownership or blocking other probes.
#[cfg(windows)]
pub(crate) fn owner_running(dir: &Path) -> Result<bool> {
    let mut file = match File::open(dir.join("instance.lock")) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e).context("Could not open the queue lock"),
    };
    match file.read(&mut [0]) {
        Ok(_) => Ok(false),
        Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
            Ok(!dir.join("instance-mailbox/closing").try_exists()?)
        }
        Err(e) => Err(e).context("Could not check the queue lock"),
    }
}

// Unix flock is advisory. Shared probes coexist and a contending launch
// distinguishes them from the real exclusive owner in try_claim.
#[cfg(unix)]
pub(crate) fn owner_running(dir: &Path) -> Result<bool> {
    let file = match crate::unix_fs::open_regular(&dir.join("instance.lock")) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e).context("Could not open the queue lock"),
    };
    match FileExt::try_lock_shared(&file) {
        Ok(()) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
            Ok(!dir.join("instance-mailbox/closing").try_exists()?)
        }
        Err(e) => Err(e).context("Could not check the queue lock"),
    }
}

pub(crate) fn create_mailbox(path: &Path) -> Result<()> {
    #[cfg(windows)]
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)?;
        let folder = crate::unix_fs::pin_directory(path)?;
        let metadata = folder.metadata()?;
        // SAFETY: geteuid takes no arguments and does not change identity.
        ensure!(
            metadata.uid() == unsafe { libc::geteuid() },
            "The mailbox belongs to another account"
        );
        if metadata.mode() & 0o077 != 0 {
            folder.set_permissions(fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

/// The open file holds the queue lock for the owner's lifetime. Leave the
/// lock file in place so competing launches always lock the same file.
#[derive(Debug)]
pub struct Instance {
    lock: File,
    mailbox: PathBuf,
    closing: AtomicBool,
}

/// The owner handles its initial link directly. Other launches publish a
/// complete request before returning `None`.
pub fn claim(dir: &Path, link: Option<&str>) -> Result<Option<Instance>> {
    claim_inner(dir, link, false, false)
}

/// The previous owner has saved its queue and started this copy. Give it
/// time to release the lock before attempting to forward a window request.
pub fn claim_after_update(dir: &Path) -> Result<Option<Instance>> {
    claim_inner(dir, None, false, true)
}

/// Browser launches already have a ticket in the inbox. Racing a second
/// launch must never enqueue an additional request to show the window.
pub fn claim_background(dir: &Path) -> Result<Option<Instance>> {
    claim_inner(dir, None, true, false)
}

fn claim_inner(
    dir: &Path,
    link: Option<&str>,
    background: bool,
    restarting: bool,
) -> Result<Option<Instance>> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    builder
        .recursive(true)
        .create(dir)
        .context("Could not create the app data directory")?;
    // Keep an absolute path across polls and use extended-length paths for
    // tempfile's Windows rename calls.
    let dir = dir.canonicalize()?;
    let mailbox = dir.join("instance-mailbox");
    create_mailbox(&mailbox).context("Could not create the instance mailbox")?;
    check_mailbox(&mailbox)?;
    #[cfg(windows)]
    let lock = {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ | FILE_SHARE_WRITE. Deny replacement while in use.
        File::options()
            .share_mode(0x01 | 0x02)
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("instance.lock"))
            .context("Could not open the queue lock")?
    };
    #[cfg(unix)]
    let lock = {
        let lock = crate::unix_fs::open_partial(&dir.join("instance.lock"))
            .context("Could not open the queue lock")?;
        let meta = lock.metadata()?;
        // SAFETY: geteuid takes no arguments and does not change identity.
        ensure!(
            meta.uid() == unsafe { libc::geteuid() },
            "The queue lock belongs to another account"
        );
        if meta.mode() & 0o077 != 0 {
            lock.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        lock
    };
    let instance = Instance {
        lock,
        mailbox,
        closing: AtomicBool::new(false),
    };
    if instance.acquire(restarting)? {
        return Ok(Some(instance));
    }
    if background {
        return Ok(None);
    }

    let message = link.unwrap_or("show");
    ensure!(message.len() <= MAX_LINK_BYTES, "URL exceeds 16 KiB");
    let id = format!("rill-{}", Uuid::new_v4().simple());
    let path = instance.mailbox.join(format!("{id}.msg"));
    // The UUID supplies the randomness. Only the final rename makes this
    // request visible to a concurrent poll, including on Windows.
    let mut temp = tempfile::Builder::new()
        .prefix(&id)
        .rand_bytes(0)
        .suffix(".tmp")
        .tempfile_in(&instance.mailbox)?;
    temp.write_all(&crate::privacy::protect(message.as_bytes())?)?;
    temp.into_temp_path()
        .persist(&path)
        .map_err(|error| error.error)
        .context("Could not forward launch request")?;

    // If the owner exited during publication, become the owner ourselves
    // unless it already consumed this request.
    if instance.acquire(false)? {
        match fs::remove_file(path) {
            Ok(()) => return Ok(Some(instance)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(None)
}

fn exclusive(lock: &File) -> Result<bool> {
    match FileExt::try_lock_exclusive(lock) {
        Ok(()) => Ok(true),
        Err(error) if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
            Ok(false)
        }
        Err(error) => Err(error).context("Could not lock the download queue"),
    }
}

#[cfg(windows)]
use exclusive as try_claim;

#[cfg(unix)]
fn try_claim(lock: &File) -> Result<bool> {
    let start = Instant::now();
    while !exclusive(lock)? {
        match FileExt::try_lock_shared(lock) {
            Ok(()) => {
                FileExt::unlock(lock)?;
                ensure!(
                    start.elapsed() < Duration::from_secs(2),
                    "The queue lock is busy"
                );
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
            Err(e) => return Err(e).context("Could not check the queue lock"),
        }
    }
    Ok(true)
}

fn check_mailbox(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_dir(),
        "Expected a directory at {}",
        path.display()
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        ensure!(
            metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Refusing a redirected instance mailbox"
        );
    }
    Ok(())
}

impl Instance {
    pub fn begin_shutdown(&self) {
        self.closing.store(true, Ordering::Release);
        let _ = File::create_new(self.mailbox.join("closing"));
    }
    pub fn is_closing(&self) -> bool {
        self.closing.load(Ordering::Acquire)
    }
    fn acquire(&self, restarting: bool) -> Result<bool> {
        let marker = self.mailbox.join("closing");
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if try_claim(&self.lock)? {
                // Clear the marker even after an interrupted shutdown.
                let _ = fs::remove_file(&marker);
                return Ok(true);
            }
            if !restarting && !marker.try_exists()? {
                return Ok(false);
            }
            ensure!(
                Instant::now() < deadline,
                "Rill is still saving your queue. Try again in a moment."
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    /// Drain in modification order. The caller validates forwarded URLs
    /// again before using them. A `None` entry requests a window raise.
    pub fn take(&self) -> Result<Vec<Option<String>>> {
        check_mailbox(&self.mailbox)?;
        let mut pending = Vec::new();
        for entry in fs::read_dir(&self.mailbox)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some((id, ext)) = name.to_str().and_then(|s| s.rsplit_once('.')) else {
                continue;
            };
            let Some(id) = id.strip_prefix("rill-") else {
                continue;
            };
            if !matches!(ext, "tmp" | "msg") || id.len() != 32 || Uuid::parse_str(id).is_err() {
                continue;
            }
            // DirEntry::metadata does not follow symlinks. A sender may
            // already have renamed its temporary file since enumeration.
            let metadata = match entry.metadata() {
                Ok(metadata) if metadata.is_file() => metadata,
                Ok(_) => continue,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            let modified = metadata.modified()?;
            if modified.elapsed().is_ok_and(|age| age >= MAX_AGE) {
                let _ = fs::remove_file(entry.path());
            } else if ext == "msg" {
                pending.push((modified, entry.path()));
            }
        }
        pending.sort_unstable();

        let mut requests = Vec::new();
        let mut status = Ok(());
        for (_, path) in pending {
            match consume(&path) {
                Ok(Some(text)) => requests.push((text != "show").then_some(text)),
                Ok(None) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => status = Err(error),
            }
        }
        // A busy file can be retried next poll. Never lose requests already
        // removed from the mailbox by returning an error in their place.
        if requests.is_empty() {
            status.context("Could not consume a launch request")?;
        }
        Ok(requests)
    }
}

/// Read one extra byte so the caller can reject an oversized message.
/// Never follow a link or wait on a pipe in a Unix mailbox.
pub(crate) fn read_message(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    #[cfg(unix)]
    let file = crate::unix_fs::open_regular(path)?;
    #[cfg(windows)]
    let file = File::open(path)?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn consume(path: &Path) -> io::Result<Option<String>> {
    let bytes = read_message(path, MAX_LINK_BYTES + 4096)?;
    fs::remove_file(path)?;
    Ok(crate::privacy::unprotect(&bytes)
        .ok()
        .and_then(|v| String::from_utf8(v).ok())
        .filter(|s| !s.is_empty() && s.len() <= MAX_LINK_BYTES))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    #[test]
    fn checking_the_queue_does_not_claim_it_or_interfere_with_background_starts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        assert!(!owner_running(path)?);
        assert!(!path.join("instance.lock").exists());
        let owner = claim_background(path)?.unwrap();
        assert!(owner_running(path)?);
        owner.begin_shutdown();
        assert!(!owner_running(path)?);
        drop(owner);
        let open_probe = File::open(path.join("instance.lock"))?;
        assert!(!owner_running(path)?);
        let owner = claim_background(path)?.unwrap();
        assert!(owner_running(path)?);
        assert!(owner.take()?.is_empty());
        drop(owner);
        assert!(!owner_running(path)?);
        drop(open_probe);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn brief_browser_probes_are_not_queue_owners_and_ipc_stays_private() -> Result<()> {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("Rill");
        drop(claim_background(&path)?);
        let probe = File::open(path.join("instance.lock"))?;
        FileExt::try_lock_shared(&probe)?;
        assert!(!owner_running(&path)?);
        let owner = std::thread::scope(|threads| {
            threads.spawn(move || {
                std::thread::sleep(Duration::from_millis(60));
                drop(probe);
            });
            claim_background(&path)
        })?
        .unwrap();
        assert!(owner_running(&path)?);
        assert_eq!(fs::metadata(path.join("instance.lock"))?.mode() & 0o077, 0);
        assert_eq!(fs::metadata(&owner.mailbox)?.mode() & 0o077, 0);
        let redirect = path.join("redirect");
        symlink(&owner.mailbox, &redirect)?;
        assert!(create_mailbox(&redirect).is_err());
        Ok(())
    }

    #[test]
    fn browser_starts_do_not_raise_an_existing_window() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let owner = claim_background(dir.path())?.unwrap();
        assert!(claim_background(dir.path())?.is_none());
        assert!(owner.take()?.is_empty());
        assert!(claim(dir.path(), None)?.is_none());
        assert_eq!(owner.take()?, vec![None]);
        Ok(())
    }

    #[test]
    fn forwards_once_and_releases_ownership_on_drop() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("Rill");
        let owner = claim(&dir, Some("https://first.test/"))?.unwrap();
        assert!(owner.take()?.is_empty());
        assert!(claim(&dir, None)?.is_none());
        assert_eq!(owner.take()?, vec![None]);

        let link = "https://example.test/a%2Fb?q=1+2&b=%23";
        assert!(claim(&dir, Some(link))?.is_none());
        assert_eq!(owner.take()?, vec![Some(link.to_owned())]);
        assert!(owner.take()?.is_empty());
        assert_eq!(fs::read_dir(&owner.mailbox)?.count(), 0);
        drop(owner);
        assert!(claim(&dir, None)?.is_some());
        Ok(())
    }

    #[test]
    fn reopening_while_quitting_waits_for_final_save() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let owner = claim(dir.path(), None)?.unwrap();
        owner.begin_shutdown();
        let saved = dir.path().join("last-save");
        let flag = saved.clone();
        std::thread::scope(|scope| -> Result<()> {
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(175));
                fs::write(flag, b"done").unwrap();
                drop(owner);
            });
            let next = claim(dir.path(), None)?.unwrap();
            assert!(saved.exists());
            assert!(!next.is_closing());
            assert!(next.take()?.is_empty());
            Ok(())
        })
    }

    #[test]
    fn simultaneous_launches_elect_one_owner_and_preserve_every_link() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        let expected: Vec<_> = (0..12).map(|i| format!("https://test/{i:02}")).collect();
        let mut owners = std::thread::scope(|scope| {
            let mut launches = Vec::new();
            for link in &expected {
                launches
                    .push(scope.spawn(move || {
                        claim(path, Some(link)).unwrap().map(|owner| (link, owner))
                    }));
            }
            // Retain the winning handle until every contender has finished.
            launches
                .into_iter()
                .filter_map(|launch| launch.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(owners.len(), 1);
        let (initial, owner) = owners.pop().unwrap();
        let mut got: Vec<_> = owner.take()?.into_iter().map(Option::unwrap).collect();
        got.push(initial.to_owned());
        got.sort();
        assert_eq!(got, expected);
        assert!(owner.take()?.is_empty());
        Ok(())
    }

    #[test]
    fn a_new_owner_can_collect_recent_unread_requests() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let owner = claim(dir.path(), None)?.unwrap();
        let link = "http://localhost:8080/file";
        assert!(claim(dir.path(), Some(link))?.is_none());
        drop(owner);

        let next = claim(dir.path(), None)?.unwrap();
        assert_eq!(next.take()?, vec![Some(link.to_owned())]);
        assert!(next.take()?.is_empty());
        Ok(())
    }

    #[test]
    fn skips_incomplete_and_unrelated_files_and_discards_stale_or_corrupt_mail() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let owner = claim(dir.path(), None)?.unwrap();
        let path = |ext: &str| {
            owner
                .mailbox
                .join(format!("rill-{}.{ext}", Uuid::new_v4().simple()))
        };
        let writing = path("tmp");
        let unrelated = owner.mailbox.join("rill-not-a-request.msg");
        let folder = path("msg");
        fs::write(&writing, "partial")?;
        fs::write(&unrelated, "keep")?;
        fs::create_dir(&folder)?;
        let old = SystemTime::now() - MAX_AGE - Duration::from_secs(60);
        for stale in [path("msg"), path("tmp")] {
            fs::write(&stale, "show")?;
            File::options().write(true).open(stale)?.set_modified(old)?;
        }
        fs::write(path("msg"), [0xff])?;
        fs::write(path("msg"), vec![b'x'; MAX_LINK_BYTES + 1])?;
        assert!(claim(dir.path(), None)?.is_none());
        assert_eq!(owner.take()?, vec![None]);
        assert_eq!(fs::read(&writing)?, b"partial");
        assert_eq!(fs::read(&unrelated)?, b"keep");
        assert!(folder.is_dir());
        assert_eq!(fs::read_dir(&owner.mailbox)?.count(), 3);
        Ok(())
    }
}
