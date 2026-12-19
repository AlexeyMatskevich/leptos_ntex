//! The values that specifications of static work compare for a
//! [`StaticPolicyError`] and for what `try_generate` returned.

use super::{StaticGenerationError, StaticGenerationReport, StaticPolicyError, StaticStorageError};
use crate::request::RequestAccessError;
use std::io;

/// An `io::Error` as a value that a leaf compares: the code of an error of
/// the OS, or the kind and the text of an error without such a code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum IoValue {
    /// An error that carries a code of the OS, by that code: its kind and its
    /// text follow from the code.
    Os(i32),
    /// An error without a code of the OS: its kind and its text.
    Made(io::ErrorKind, String),
}

impl IoValue {
    /// The value of `error`.
    pub(crate) fn of(error: &io::Error) -> Self {
        match error.raw_os_error() {
            Some(code) => Self::Os(code),
            None => Self::Made(error.kind(), error.to_string()),
        }
    }

    /// The value of an error of the OS of `errno`.
    #[cfg(unix)]
    pub(crate) fn os(errno: rustix::io::Errno) -> Self {
        Self::Os(errno.raw_os_error())
    }

    /// The value of the error that a [`crate::checkpoint::BlockingAction::Fail`]
    /// of `kind` returns.
    pub(crate) fn armed(kind: io::ErrorKind) -> Self {
        Self::of(&crate::checkpoint::failure(kind))
    }
}

/// A [`StaticPolicyError`] as a value that a leaf compares: its variant and
/// the fields that the rustdoc of the variant names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PolicyErrorValue {
    /// [`StaticStorageError::Io`], by the [`IoValue`] of its `io::Error`.
    Io(IoValue),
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
            StaticPolicyError::Storage(StaticStorageError::Io(error)) => {
                Self::Io(IoValue::of(error))
            }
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
