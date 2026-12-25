//! Which image the next boot starts from: the one the update store names when there is a store
//! ([`ImageStore::start_image`]), else the image folder the configuration names.

use std::fs;
use std::path::{Path, PathBuf};

use super::store::ImageStore;

/// The image the next boot starts from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentImage {
    /// The image's folder, which holds its `image.json`.
    pub dir: PathBuf,
    /// The image's version: the one the store names, or the one `image.json` names. `None`
    /// for a folder whose `image.json` is missing or names no version.
    pub version: Option<String>,
    /// The Android major version of the store's image. `None` without a store, which keeps no
    /// record of it.
    pub android_major: Option<u32>,
    /// The version of a new image this one is booted instead of, until that one has its copy.
    pub instead_of: Option<String>,
}

/// The image the next boot uses. With a `store` it is the one the store names, which an update
/// changes while the service runs; without one it is the folder `configured_dir`.
pub fn current_image(
    store: Option<&ImageStore>,
    configured_dir: Option<&Path>,
) -> Result<CurrentImage, String> {
    image_to_boot(store, configured_dir, None)
}

/// [`current_image`] for a start that was already decided to boot the store's image `decided`.
pub fn image_to_boot(
    store: Option<&ImageStore>,
    configured_dir: Option<&Path>,
    decided: Option<&str>,
) -> Result<CurrentImage, String> {
    if let Some(store) = store {
        let start = match decided {
            Some(version) => store.start_image_as(version),
            None => store.start_image(),
        }
        .map_err(|e| e.to_string())?;
        return Ok(CurrentImage {
            dir: store.image_dir(&start.image.version),
            version: Some(start.image.version),
            android_major: Some(start.image.android_major),
            instead_of: start.waiting.map(|waiting| waiting.version),
        });
    }
    let dir = configured_dir.ok_or("the configuration names no image to boot")?;
    let version = fs::read_to_string(dir.join("image.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|manifest| manifest["version"].as_str().map(str::to_string));
    Ok(CurrentImage {
        dir: dir.to_path_buf(),
        version,
        android_major: None,
        instead_of: None,
    })
}
