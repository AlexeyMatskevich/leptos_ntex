//! Ntex-backed [`server_fn::response`] types.

use bytes::Bytes as SfBytes;
use futures::{Stream, StreamExt};
use ntex::http::{
    StatusCode,
    body::{Body, BodyStream},
    header::{self, HeaderValue},
};
use ntex::util::Bytes as NBytes;
use ntex::web::HttpResponse;
use server_fn::{
    error::{FromServerFnError, ServerFnErrorErr},
    response::{Res, TryRes},
};
use std::io;

use crate::request::{Affine, RequestAccessError};

/// The response of a server function: an ntex [`HttpResponse`].
///
/// It lives in the request scope as [`NtexRequest`](crate::NtexRequest)
/// says. When `Res::content_type` or `Res::redirect` cannot reach it, this
/// value becomes unavailable, and [`Self::try_take`] returns the error.
///
/// The constructors of `TryRes` return the error that the error type of the
/// function builds from [`ServerFnErrorErr::Response`] when the media type
/// that they get is not a header value.
///
/// In the service of a server function, the response of a WebSocket server
/// function carries its upgrade until the outermost of the services of server
/// functions around the function switches the connection or returns that
/// response without the upgrade, as `try_into_websocket` of
/// [`NtexRequest`](crate::NtexRequest) describes.
pub struct NtexServerResponse(Repr);

/// The native response, or why it is not available.
enum Repr {
    // `refused` is the error of the first change that could not reach it.
    Native {
        handle: Affine<HttpResponse>,
        refused: Option<RequestAccessError>,
    },
    // No native response was registered.
    Absent(RequestAccessError),
}

impl NtexServerResponse {
    /// Registers `response` as [`NtexRequest::try_new`](crate::NtexRequest::try_new)
    /// registers a request.
    ///
    /// # Errors
    ///
    /// [`RequestAccessError::MissingScope`] when no scope is open on this
    /// thread then.
    pub fn try_new(response: HttpResponse) -> Result<Self, RequestAccessError> {
        Affine::try_new(response).map(|handle| {
            Self(Repr::Native {
                handle,
                refused: None,
            })
        })
    }

    /// Returns the native response.
    ///
    /// # Errors
    ///
    /// For an unavailable value, its error, on any thread and in any state
    /// of the request scope. For any other value, those that
    /// [`Request::with`](crate::Request::with) returns, with the thread that
    /// created this value as the origin thread and its request scope as the
    /// scope.
    pub fn try_take(self) -> Result<HttpResponse, RequestAccessError> {
        match self.0 {
            Repr::Native {
                handle,
                refused: None,
            } => handle.try_take(),
            Repr::Native {
                handle,
                refused: Some(error),
            } => {
                drop(handle);
                Err(error)
            }
            Repr::Absent(error) => Err(error),
        }
    }

    /// Returns the native response.
    ///
    /// # Panics
    ///
    /// Where [`Self::try_take`] returns an error.
    pub fn take(self) -> HttpResponse {
        self.try_take()
            .expect("NtexServerResponse::take requires its live origin scope")
    }

    /// [`Self::try_new`], or an unavailable value.
    pub(crate) fn of(response: HttpResponse) -> Self {
        Self::try_new(response).unwrap_or_else(Self::unavailable)
    }

    /// An unavailable value with `error`.
    pub(crate) fn unavailable(error: RequestAccessError) -> Self {
        Self(Repr::Absent(error))
    }

    /// Reads the native response on its origin thread.
    #[cfg(test)]
    pub(crate) fn with<R>(
        &self,
        work: impl FnOnce(&HttpResponse) -> R,
    ) -> Result<R, RequestAccessError> {
        match &self.0 {
            Repr::Native {
                handle,
                refused: None,
            } => handle.with(work),
            Repr::Native {
                refused: Some(error),
                ..
            }
            | Repr::Absent(error) => Err(*error),
        }
    }

    /// Changes the native response on its origin thread; when it cannot be
    /// reached, records the error beside the handle and returns `None`. A
    /// value that is unavailable already is left as it is, with `None`.
    pub(crate) fn with_mut<R>(&mut self, work: impl FnOnce(&mut HttpResponse) -> R) -> Option<R> {
        let Repr::Native { handle, refused } = &mut self.0 else {
            return None;
        };
        if refused.is_some() {
            return None;
        }
        match handle.with_mut(work) {
            Ok(result) => Some(result),
            Err(error) => {
                *refused = Some(error);
                None
            }
        }
    }
}

impl From<HttpResponse> for NtexServerResponse {
    /// # Panics
    ///
    /// Where [`NtexServerResponse::try_new`] returns an error.
    fn from(value: HttpResponse) -> Self {
        Self::try_new(value).expect(
            "NtexServerResponse::from requires a running ntex System or an active RequestScope",
        )
    }
}

/// The future of a service for a request that it cannot read.
pub(crate) fn unreadable(
    error: RequestAccessError,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = NtexServerResponse> + Send>> {
    Box::pin(std::future::ready(NtexServerResponse::unavailable(error)))
}

/// What `Res::redirect` of [`NtexServerResponse`] leaves in the extensions of
/// the response whose status it sets to `302`: the status of that response
/// before the first such call.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Redirected {
    pub(crate) replaced: StatusCode,
}

impl<E> TryRes<E> for NtexServerResponse
where
    E: FromServerFnError,
{
    fn try_from_string(content_type: &str, data: String) -> Result<Self, E> {
        answering(content_type, Body::from(data))
    }

    fn try_from_bytes(content_type: &str, data: SfBytes) -> Result<Self, E> {
        answering(content_type, Body::from(NBytes::copy_from_slice(&data)))
    }

    fn try_from_stream(
        content_type: &str,
        data: impl Stream<Item = Result<SfBytes, SfBytes>> + Send + 'static,
    ) -> Result<Self, E> {
        let pinned = Box::pin(data.map(|data| {
            data.map(|b| NBytes::copy_from_slice(&b))
                .map_err(|e| io::Error::other(String::from_utf8_lossy(&e).to_string()))
        }));
        answering(content_type, Body::from_message(BodyStream::new(pinned)))
    }
}

/// A `200` response with `body` and the `Content-Type` `content_type`,
/// registered by [`NtexServerResponse::try_new`]; the error of server_fn for
/// a response when `content_type` is not a header value or that
/// registration fails.
fn answering<E: FromServerFnError>(
    content_type: &str,
    body: Body,
) -> Result<NtexServerResponse, E> {
    let failed = |error: &dyn std::fmt::Display| {
        E::from_server_fn_error(ServerFnErrorErr::Response(error.to_string()))
    };
    let content_type = HeaderValue::from_str(content_type).map_err(|error| failed(&error))?;
    let mut response = HttpResponse::with_body(StatusCode::OK, body);
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, content_type);
    NtexServerResponse::try_new(response).map_err(|error| failed(&error))
}

impl Res for NtexServerResponse {
    fn error_response(path: &str, err: SfBytes) -> Self {
        Self::of(
            HttpResponse::InternalServerError()
                .header(server_fn::error::SERVER_FN_ERROR_HEADER, path)
                .body(NBytes::copy_from_slice(&err)),
        )
    }

    fn content_type(&mut self, content_type: &str) {
        // Degrade gracefully on an invalid header value rather than panic,
        // but log it, as `redirect` in `response.rs` does for an invalid
        // `Location`.
        match HeaderValue::from_str(content_type) {
            Ok(content_type) => {
                self.with_mut(|native| {
                    native
                        .headers_mut()
                        .insert(header::CONTENT_TYPE, content_type)
                });
            }
            Err(_) => {
                crate::diag::report(crate::diag::Level::Warn, || {
                    format!(
                        "skipped server-fn Content-Type: {content_type:?} is not a valid header value"
                    )
                });
            }
        }
    }

    fn redirect(&mut self, path: &str) {
        match HeaderValue::from_str(path) {
            Ok(path) => {
                self.with_mut(|native| {
                    if !native.extensions().contains::<Redirected>() {
                        let replaced = native.status();
                        native.extensions_mut().insert(Redirected { replaced });
                    }
                    *native.status_mut() = StatusCode::FOUND;
                    native.headers_mut().insert(header::LOCATION, path);
                });
            }
            Err(_) => {
                crate::diag::report(crate::diag::Level::Warn, || {
                    format!(
                        "skipped server-fn redirect: {path:?} is not a valid Location header value"
                    )
                });
            }
        }
    }
}
