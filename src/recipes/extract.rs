//! Expand only the handle held across the successful SHA-256 check. Stage a
//! fresh tree on the same volume and never merge it into an existing folder.
use super::{check_folder, check_subfolders, validate_relative};
use crate::{destination, model::Job, names, shell, work, zip_select};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::HashSet,
    fs::{self, File},
    io,
    path::Path,
};
use tokio_util::sync::CancellationToken;

const MAX_OUTPUT: u64 = 4 * 1024 * 1024 * 1024;
const MAX_RATIO: u64 = 200;

pub(crate) fn extract(
    job: &Job,
    source: &Path,
    name: &str,
    verified: Option<&File>,
    cancel: &CancellationToken,
) -> Result<String> {
    let archive = verified.context("ZIP extraction requires a verified download")?;
    let hash = job.expected.as_deref().context("Missing ZIP checksum")?;
    check_folder(job)?;
    ensure!(
        job.extract_zip
            && job.recipe_root.is_some()
            && name == names::sanitize(name)
            && name.to_ascii_lowercase().ends_with(".zip")
            && source.parent() == Some(job.temp().as_path())
            && work::regular(source)?
            && work::file_id(source)? == work::opened_file_id(archive)?,
        "Expected a verified .zip file in the recipe download folder"
    );
    let entries = zip_select::local_entries(archive, hash)?;
    let mut bytes = 0;
    let mut paths = HashSet::new();
    for entry in &entries {
        let path = entry.path.replace('\\', "/");
        validate_relative(&path).context("Unsafe ZIP member path")?;
        ensure!(paths.insert(path.to_lowercase()), "Duplicate ZIP file name");
        ensure!(
            entry.size <= entry.compressed.saturating_mul(MAX_RATIO)
                && entry.size <= MAX_OUTPUT - bytes,
            "ZIP exceeds the extraction limit of 4 GiB or 200× expansion"
        );
        bytes += entry.size;
    }
    ensure!(
        destination::free_space(&job.folder).is_none_or(|n| n >= bytes),
        "Not enough free space to extract the ZIP"
    );

    let root = job.folder.canonicalize()?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".rill-unpack-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let temp = builder.tempdir_in(&root)?;
    for entry in entries {
        ensure!(!cancel.is_cancelled(), "Paused");
        let output = temp.path().join(entry.path.replace('\\', "/"));
        let parent = output.parent().context("Missing ZIP parent folder")?;
        check_subfolders(temp.path(), parent)?;
        fs::create_dir_all(parent)?;
        check_subfolders(temp.path(), parent)?;
        let mut target = File::create_new(&output).context("Conflicting ZIP paths")?;
        zip_select::unpack_local(archive, &entry, &mut target, cancel)?;
        target.sync_data()?;
        drop(target);
        // Ignore archive permissions and preserve Rill's normal Internet
        // marking / quarantine policy for each individual extracted file.
        shell::mark_download(&output)?;
    }
    check_folder(job)?;
    ensure!(
        root == job.folder.canonicalize()?
            && work::file_id(source)? == work::opened_file_id(archive)?,
        "Recipe destination or verified ZIP changed during extraction"
    );
    let stem = names::sanitize(&name[..name.len() - 4]);
    for i in 0..10_000 {
        ensure!(!cancel.is_cancelled(), "Paused");
        let folder = names::numbered(&stem, i);
        let dest = root.join(&folder);
        match fs::symlink_metadata(&dest) {
            Ok(_) => continue,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        match work::move_new(temp.path(), &dest) {
            Ok(()) => {
                let _ = temp.keep();
                return Ok(folder);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).context("Cannot save the extracted folder"),
        }
    }
    bail!("Too many extracted folders already have that name")
}
