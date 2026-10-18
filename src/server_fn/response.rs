//! Ntex-backed [`server_fn::response`] types.

use bytes::Bytes as SfBytes;
use futures::{Stream, StreamExt};
use ntex::http::{
    StatusCode,
    header::{self, HeaderValue},
};
use ntex::util::Bytes as NBytes;
use ntex::web::HttpResponse;
use send_wrapper::SendWrapper;
use server_fn::{
    error::FromServerFnError,
    response::{Res, TryRes},
};
use std::io;

/// Wraps an ntex [`HttpResponse`] for use as a server function output.
///
/// Implements [`server_fn::response::TryRes`] and [`server_fn::response::Res`]
/// so the server-function runtime can build responses of the expected
/// content-type. ntex's [`HttpResponse`] is not [`Send`], hence the
/// [`SendWrapper`].
///
/// # Panics
///
/// [`SendWrapper`] panics if the wrapped response is accessed or dropped on a
/// thread other than the one that created it. ntex pins request handling to a
/// single worker thread, so this never fires in normal use; the hazard only
/// appears if the response is deliberately moved across threads — the same
/// cross-thread invariant documented on [`Request`](crate::request::Request).
///
/// Construct with [`NtexServerResponse::from`] and consume with [`NtexServerResponse::take`].
///
/// In the service of a server function, the response of a WebSocket server
/// function carries its upgrade until the outermost of the services of server
/// functions around the function switches the connection or returns that
/// response without the upgrade, as `try_into_websocket` of
/// [`NtexRequest`](crate::NtexRequest) describes.
pub struct NtexServerResponse(pub SendWrapper<HttpResponse>);

impl NtexServerResponse {
    /// Consumes the wrapper and returns the inner ntex response.
    pub fn take(self) -> HttpResponse {
        self.0.take()
    }
}

impl From<HttpResponse> for NtexServerResponse {
    fn from(value: HttpResponse) -> Self {
        Self(SendWrapper::new(value))
    }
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
        Ok(Self(SendWrapper::new(
            HttpResponse::Ok().content_type(content_type).body(data),
        )))
    }

    fn try_from_bytes(content_type: &str, data: SfBytes) -> Result<Self, E> {
        Ok(Self(SendWrapper::new(
            HttpResponse::Ok()
                .content_type(content_type)
                .body(NBytes::copy_from_slice(&data)),
        )))
    }

    fn try_from_stream(
        content_type: &str,
        data: impl Stream<Item = Result<SfBytes, SfBytes>> + Send + 'static,
    ) -> Result<Self, E> {
        let pinned = Box::pin(data.map(|data| {
            data.map(|b| NBytes::copy_from_slice(&b))
                .map_err(|e| io::Error::other(String::from_utf8_lossy(&e).to_string()))
        }));
        Ok(Self(SendWrapper::new(
            HttpResponse::Ok()
                .content_type(content_type)
                .streaming(pinned),
        )))
    }
}

impl Res for NtexServerResponse {
    fn error_response(path: &str, err: SfBytes) -> Self {
        Self(SendWrapper::new(
            HttpResponse::InternalServerError()
                .header(server_fn::error::SERVER_FN_ERROR_HEADER, path)
                .body(NBytes::copy_from_slice(&err)),
        ))
    }

    fn content_type(&mut self, content_type: &str) {
        // Degrade gracefully on an invalid header value rather than panic,
        // but log it, as `redirect` in `response.rs` does for an invalid
        // `Location`.
        match HeaderValue::from_str(content_type) {
            Ok(content_type) => {
                self.0
                    .headers_mut()
                    .insert(header::CONTENT_TYPE, content_type);
            }
            Err(_) => {
                #[cfg(feature = "tracing")]
                tracing::warn!(
                    "skipped server-fn Content-Type: {content_type:?} is not a valid header value"
                );
                #[cfg(not(feature = "tracing"))]
                eprintln!(
                    "skipped server-fn Content-Type: {content_type:?} is not a valid header value"
                );
            }
        }
    }

    fn redirect(&mut self, path: &str) {
        match HeaderValue::from_str(path) {
            Ok(path) => {
                if !self.0.extensions().contains::<Redirected>() {
                    let replaced = self.0.status();
                    self.0.extensions_mut().insert(Redirected { replaced });
                }
                *self.0.status_mut() = StatusCode::FOUND;
                self.0.headers_mut().insert(header::LOCATION, path);
            }
            Err(_) => {
                #[cfg(feature = "tracing")]
                tracing::warn!(
                    "skipped server-fn redirect: {path:?} is not a valid Location header value"
                );
                #[cfg(not(feature = "tracing"))]
                eprintln!(
                    "skipped server-fn redirect: {path:?} is not a valid Location header value"
                );
            }
        }
    }
}
