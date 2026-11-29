//! The values that specifications of static work compare for a
//! [`StaticPolicyError`] and for what `try_generate` returned.

use super::{StaticGenerationError, StaticGenerationReport, StaticPolicyError, StaticStorageError};
use crate::request::RequestAccessError;
use std::io;

/// A [`StaticPolicyError`] as a value that a leaf compares: its variant and
/// the fields that the rustdoc of the variant names. An `io::Error` is held
/// by its kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PolicyErrorValue {
    /// [`StaticStorageError::Io`], by the kind of its `io::Error`.
    Io(io::ErrorKind),
    /// [`StaticPolicyError::Storage`] of any other [`StaticStorageError`].
    Storage(StaticStorageError),
    /// [`StaticPolicyError::WorkCapacity`].
    WorkCapacity { resource: &'static str, limit: u64 },
    /// [`StaticPolicyError::AlreadyStarted`].
    AlreadyStarted,
    /// [`StaticPolicyError::ConflictingPolicy`].
    ConflictingPolicy,
    /// [`StaticPolicyError::Render`] with its text.
    Render(String),
    /// [`StaticPolicyError::UnlistedRoute`].
    UnlistedRoute,
    /// [`StaticPolicyError::Request`].
    Request(RequestAccessError),
    /// [`StaticPolicyError::Blocking`].
    Blocking { step: &'static str },
    /// [`StaticPolicyError::InvalidPath`].
    InvalidPath,
}

impl PolicyErrorValue {
    /// The value of `error`.
    pub(crate) fn of(error: &StaticPolicyError) -> Self {
        match error {
            StaticPolicyError::Storage(StaticStorageError::Io(error)) => Self::Io(error.kind()),
            StaticPolicyError::Storage(error) => Self::Storage(error.clone()),
            StaticPolicyError::WorkCapacity { resource, limit } => Self::WorkCapacity {
                resource,
                limit: *limit,
            },
            StaticPolicyError::AlreadyStarted => Self::AlreadyStarted,
            StaticPolicyError::ConflictingPolicy => Self::ConflictingPolicy,
            StaticPolicyError::Render(text) => Self::Render(text.clone()),
            StaticPolicyError::UnlistedRoute => Self::UnlistedRoute,
            StaticPolicyError::Request(error) => Self::Request(*error),
            StaticPolicyError::Blocking { step } => Self::Blocking { step },
            StaticPolicyError::InvalidPath => Self::InvalidPath,
        }
    }
}

/// What `try_generate` returned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Generated {
    /// `Ok`, with the completed pages of its report.
    Report { completed: usize },
    /// `Err`, with its completed pages and its failures in their order.
    Error {
        completed: usize,
        failures: Vec<(String, PolicyErrorValue)>,
    },
}

impl Generated {
    /// [`Self::Report`] with `completed` pages.
    pub(crate) fn reported(completed: usize) -> Self {
        Self::Report { completed }
    }

    /// [`Self::Error`] with `completed` pages and `failures`.
    pub(crate) fn failed(completed: usize, failures: Vec<(String, PolicyErrorValue)>) -> Self {
        Self::Error {
            completed,
            failures,
        }
    }

    /// The value of `result`.
    pub(crate) fn of(result: &Result<StaticGenerationReport, StaticGenerationError>) -> Self {
        match result {
            Ok(report) => Self::Report {
                completed: report.completed,
            },
            Err(error) => Self::Error {
                completed: error.completed(),
                failures: error
                    .failures()
                    .iter()
                    .map(|(path, error)| (path.clone(), PolicyErrorValue::of(error)))
                    .collect(),
            },
        }
    }
}
