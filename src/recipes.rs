//! A saved recipe is data only. Every run prepares fresh ordinary HTTP jobs
//! and snapshots the current default folder and one common notification group.
use crate::{
    checksum, connectivity, links,
    model::{Add, Batch, Job, Settings},
    names, privacy, quality, storage,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fs, io, path::Path, sync::Mutex};
use url::Url;
use uuid::Uuid;

mod extract;
pub(crate) use extract::extract;
#[cfg(test)]
mod tests;

const STORE: &str = "recipes.json";
const MAX_RECIPES: usize = 100;
const MAX_FILES: usize = 100;
const MISSING: &str = "This recipe no longer exists. Reopen Download recipes.";
// Loads can repair a damaged primary, so serialize reads with edits.
static ACCESS: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub id: Option<Uuid>,
    pub name: String,
    pub files: Vec<RecipeFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecipeFile {
    pub url: String,
    #[serde(default)]
    pub subfolder: String,
    pub sha256: Option<String>,
    #[serde(default)]
    pub extract_zip: bool,
}

fn validate_relative(value: &str) -> Result<()> {
    ensure!(
        value.len() <= 1024
            && value.split('/').count() <= 16
            && value.split('/').all(|part| {
                !part.is_empty() && !part.contains('\\') && names::sanitize(part) == part
            }),
        "Use a relative subfolder such as Books/Reference without special names or dots at the edges"
    );
    Ok(())
}

impl RecipeFile {
    fn validate(&mut self) -> Result<()> {
        self.url = links::normalize(&self.url)?;
        let url = Url::parse(&self.url)?;
        ensure!(
            url.domain().is_some()
                && connectivity::internet_host(&url)
                && matches!(url.query(), None | Some("download=1" | "raw=1"))
                && !quality::supported(&self.url)
                && quality::playlist_url(&self.url).is_none(),
            "Use a public direct HTTP or HTTPS file link with a domain name and no private parameters"
        );
        self.subfolder = self.subfolder.replace('\\', "/");
        if !self.subfolder.is_empty() {
            validate_relative(&self.subfolder)?;
        }
        self.sha256 = self
            .sha256
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(checksum::normalize)
            .transpose()?;
        if self.extract_zip {
            ensure!(
                url.path().to_ascii_lowercase().ends_with(".zip"),
                "Extraction requires a direct .zip link"
            );
            ensure!(
                self.sha256.is_some(),
                "Enter the publisher’s SHA-256 to extract this ZIP"
            );
        }
        Ok(())
    }
}

impl Recipe {
    fn validate(&mut self) -> Result<()> {
        self.name = self.name.trim().to_owned();
        ensure!(
            (1..=80).contains(&self.name.chars().count())
                && !self.name.chars().any(char::is_control),
            "Enter a recipe name of up to 80 characters"
        );
        ensure!(
            (1..=MAX_FILES).contains(&self.files.len()),
            "A recipe needs 1 to {MAX_FILES} files"
        );
        let mut seen = HashSet::new();
        for (i, file) in self.files.iter_mut().enumerate() {
            let number = i + 1;
            file.validate().with_context(|| format!("File {number}"))?;
            ensure!(
                seen.insert((&file.url, file.subfolder.to_lowercase())),
                "File {number} repeats a link in the same folder"
            );
        }
        Ok(())
    }
}

// Decode inside storage::load so recovery from a damaged primary checks both
// the encrypted payload and the recipe schema before rotating the backup.
#[derive(Default, Serialize, Deserialize)]
struct Library {
    #[serde(
        serialize_with = "privacy::jobs::serialize",
        deserialize_with = "decode"
    )]
    recipes: Vec<Recipe>,
}

fn decode<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Recipe>, D::Error> {
    privacy::decode(&String::deserialize(d)?).map_err(serde::de::Error::custom)
}

fn load(dir: &Path) -> Result<Vec<Recipe>> {
    Ok(storage::load::<Library>(&dir.join(STORE))?.recipes)
}

pub fn list(dir: &Path) -> Result<Vec<Recipe>> {
    let _guard = ACCESS.lock().unwrap_or_else(|e| e.into_inner());
    load(dir)
}

pub fn save(dir: &Path, mut recipe: Recipe) -> Result<Vec<Recipe>> {
    recipe.validate()?;
    let _guard = ACCESS.lock().unwrap_or_else(|e| e.into_inner());
    let mut items = load(dir)?;
    let name = recipe.name.to_lowercase();
    ensure!(
        !items
            .iter()
            .any(|item| item.id != recipe.id && item.name.to_lowercase() == name),
        "Choose a different name. That recipe already exists."
    );
    if recipe.id.is_some() {
        let item = items
            .iter_mut()
            .find(|r| r.id == recipe.id)
            .context(MISSING)?;
        *item = recipe;
    } else {
        ensure!(
            items.len() < MAX_RECIPES,
            "You can save up to {MAX_RECIPES} recipes"
        );
        recipe.id = Some(Uuid::new_v4());
        items.push(recipe);
    }
    let library = Library { recipes: items };
    ensure!(
        serde_json::to_vec(&library.recipes)?.len() <= 4 * 1024 * 1024,
        "The recipe library exceeds 4 MiB. Remove unused recipes first."
    );
    storage::save(&dir.join(STORE), &library)?;
    Ok(library.recipes)
}

pub fn delete(dir: &Path, id: Uuid) -> Result<Vec<Recipe>> {
    let _guard = ACCESS.lock().unwrap_or_else(|e| e.into_inner());
    let mut recipes = load(dir)?;
    let index = recipes
        .iter()
        .position(|r| r.id == Some(id))
        .context(MISSING)?;
    recipes.remove(index);
    let library = Library { recipes };
    // Explicit deletion should not leave the removed links in the backup.
    storage::replace_both(&dir.join(STORE), &library)?;
    Ok(library.recipes)
}

pub fn prepare(dir: &Path, id: Uuid, settings: &Settings) -> Result<Vec<Job>> {
    let mut recipe = list(dir)?
        .into_iter()
        .find(|r| r.id == Some(id))
        .context(MISSING)?;
    recipe.validate()?;
    let batch = (recipe.files.len() > 1).then(|| Batch {
        id: Uuid::new_v4(),
        limit: 0,
    });
    recipe
        .files
        .into_iter()
        .map(|file| {
            let folder = settings.folder.join(file.subfolder);
            check_subfolders(&settings.folder, &folder)?;
            let mut jobs = Add {
                urls: file.url,
                folder: Some(folder),
                sha256: file.sha256,
                ..Default::default()
            }
            .prepare(settings)?;
            ensure!(jobs.len() == 1, "Choose one direct link per file");
            let mut job = jobs.remove(0);
            ensure!(
                job.quality.is_none() && job.torrent.is_none(),
                "Choose a direct file link"
            );
            job.batch = batch;
            job.recipe_root = Some(settings.folder.clone());
            job.extract_zip = file.extract_zip;
            Ok(job)
        })
        .collect()
}

fn check_subfolders(root: &Path, folder: &Path) -> Result<()> {
    let mut path = root.to_owned();
    for part in folder
        .strip_prefix(root)
        .context("Recipe folder changed")?
        .components()
    {
        let std::path::Component::Normal(name) = part else {
            anyhow::bail!("Invalid recipe folder");
        };
        let name = name.to_str().context("Invalid recipe folder")?;
        validate_relative(name)?;
        path.push(name);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        #[cfg(windows)]
        let link = {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        };
        #[cfg(unix)]
        let link = meta.is_symlink();
        ensure!(
            meta.is_dir() && !link,
            "A recipe subfolder is a file or link"
        );
    }
    Ok(())
}

/// Recheck before staging and publication, including after a pause or restart.
pub(crate) fn check_folder(job: &Job) -> Result<()> {
    if let Some(root) = &job.recipe_root {
        check_subfolders(root, &job.folder)?;
    } else {
        ensure!(!job.extract_zip, "ZIP extraction needs a recipe folder");
    }
    Ok(())
}
