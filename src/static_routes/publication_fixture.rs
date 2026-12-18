//! The publisher, the page files, the stray entries and the projection of
//! response parts that specifications of static work and of the file routes
//! use.

use super::{
    METADATA_DIRECTORY, PUBLICATION_LOCK, Permit, StaticPolicyError, StaticRoutePolicy,
    StaticStorageError, storage, write_static_route_managed,
};
use crate::path::ArtifactPath;
use crate::response::{ResponseOptions, ResponseParts};
use leptos::config::LeptosOptions;
use ntex::http::StatusCode;
use std::path::{Path, PathBuf};

/// The publication lock of `dir`, held shared.
pub(super) fn publication_lock(
    dir: &cap_std::fs::Dir,
) -> std::io::Result<crate::fs_boundary::FileLock> {
    use crate::fs_boundary::{Anchor, FileLock, LockMode, open_lock_entry};
    let entry = open_lock_entry(Anchor::Capability(dir), Path::new(PUBLICATION_LOCK), false)?;
    FileLock::acquire(entry, LockMode::Shared)
}

/// Publishes `html` as the page of `path` with the response parts of
/// `response_options` through [`write_static_route_managed`], without a
/// policy and without a render permit. A `path` that [`ArtifactPath::parse`]
/// refuses fails the specification.
pub(crate) async fn publish(
    options: &LeptosOptions,
    response_options: Option<ResponseOptions>,
    path: &str,
    html: String,
) -> Result<(), StaticPolicyError> {
    write_at_site_root(options, response_options, path.into(), html, None, None).await
}

/// [`write_static_route_managed`], with the [`ResponseOptions::snapshot`] of
/// `response_options`, into the site root that a generation of
/// `options` with `policy` publishes into: the site root of `policy`; without
/// a policy, the root of [`Resolution::Open`] of [`SiteRoot::of`] of the site
/// root of `options`, and for [`Resolution::Missing`] the root that
/// [`Place::make`] gives, with `storage::unmanaged_above` refusing with
/// [`StaticStorageError::BindingRequired`] as its precheck, as a generation
/// takes it when it starts.
///
/// [`SiteRoot::of`]: crate::fs_boundary::SiteRoot::of
/// [`Resolution::Open`]: crate::fs_boundary::Resolution::Open
/// [`Resolution::Missing`]: crate::fs_boundary::Resolution::Missing
/// [`Place::make`]: crate::fs_boundary::Place::make
pub(super) async fn write_at_site_root(
    options: &LeptosOptions,
    response_options: Option<ResponseOptions>,
    artifact: ArtifactPath,
    html: String,
    policy: Option<StaticRoutePolicy>,
    render_permit: Option<Permit>,
) -> Result<(), StaticPolicyError> {
    let root = match &policy {
        Some(policy) => policy.storage().root().clone(),
        None => match crate::fs_boundary::SiteRoot::of(Path::new(&*options.site_root))
            .map_err(StaticStorageError::from)?
        {
            crate::fs_boundary::Resolution::Open(root, ()) => root,
            crate::fs_boundary::Resolution::Missing(place) => {
                place
                    .make(
                        |existing, missing| {
                            storage::unmanaged_above(
                                existing,
                                missing,
                                StaticStorageError::BindingRequired,
                            )
                        },
                        |_| Ok::<_, StaticStorageError>(()),
                    )?
                    .0
            }
        },
    };
    let destination =
        super::Destination::new(root, policy, artifact, PathBuf::from(&*options.site_root));
    let parts = response_options
        .as_ref()
        .and_then(ResponseOptions::snapshot)
        .unwrap_or_default();
    write_static_route_managed(&destination, parts, html, render_permit)
        .await
        .map_err(|failure| failure.error)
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

/// A moment more than [`SETTLE`](super::verified::SETTLE) after the time of
/// each file that a specification writes: at it the memory of verified pairs
/// answers only with a pair that it recorded as settled, so a read checks a
/// pair that a publisher has just written against its files.
pub(super) fn settled_read_moment() -> std::time::SystemTime {
    std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1 << 34)
}

/// The header fields of response parts: each name with its values in the
/// order of the parts.
pub(super) type HeaderFields = std::collections::BTreeMap<String, Vec<Vec<u8>>>;

/// What a read gives of the response parts of a page: `None` without parts,
/// and otherwise their status and their header fields.
pub(super) fn parts_read(
    parts: Option<ResponseParts>,
) -> Option<(Option<StatusCode>, HeaderFields)> {
    parts.map(|ResponseParts { status, headers }| {
        let mut fields = HeaderFields::new();
        for (name, value) in &headers {
            fields
                .entry(name.as_str().to_owned())
                .or_default()
                .push(value.as_bytes().to_vec());
        }
        (status, fields)
    })
}

/// The header field `x-generation: {generation}` alone, as [`parts_read`]
/// gives header fields.
pub(super) fn generation_field(generation: &str) -> HeaderFields {
    HeaderFields::from([(
        "x-generation".to_owned(),
        vec![generation.as_bytes().to_vec()],
    )])
}
