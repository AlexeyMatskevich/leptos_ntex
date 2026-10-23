//! The publisher, the page files and the stray entries that specifications
//! of static work use.

use super::{METADATA_DIRECTORY, StaticPolicyError, write_static_route_managed};
use crate::path::ArtifactPath;
use crate::response::ResponseOptions;
use leptos::config::LeptosOptions;
use std::path::{Path, PathBuf};

/// Publishes `html` as the page of `path` with the response parts of
/// `response_options` through [`write_static_route_managed`], without a
/// policy and without a render permit. A `path` that [`ArtifactPath::parse`]
/// refuses fails the specification.
pub(super) async fn publish(
    options: &LeptosOptions,
    response_options: Option<ResponseOptions>,
    path: &str,
    html: String,
) -> Result<(), StaticPolicyError> {
    write_static_route_managed(options, response_options, path.into(), html, None, None).await
}

/// Whether `name` is a hidden entry of static publication other than its
/// lock files and metadata directory, such as a staged file.
pub(super) fn is_stray_entry(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy();
    name.starts_with(".leptos-") && !name.ends_with(".lock") && name != METADATA_DIRECTORY
}

/// The file under `options.site_root` that the page of `path` is stored in,
/// as [`ArtifactPath::parse`] names it.
pub(super) fn static_path(options: &LeptosOptions, path: &str) -> Option<PathBuf> {
    let artifact = ArtifactPath::parse(path).ok()?;
    Some(Path::new(&*options.site_root).join(artifact.file().as_path()))
}
