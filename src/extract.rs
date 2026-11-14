//! Helpers for running [`FromRequest`](ntex::web::FromRequest) extractors
//! inside a server function.

use leptos::context::use_context;
use ntex::http::Payload;
use ntex::web::ErrorRenderer;
use server_fn::error::ServerFnErrorErr;
use std::{
    fmt::Display,
    future::{Future, poll_fn},
    pin::Pin,
};

use crate::request::{Request, RequestAccessError};

/// Runs an ntex [`FromRequest`](ntex::web::FromRequest) extractor inside a
/// server function, using the default error renderer.
///
/// Note that ntex extractors that consume the request body will not work here —
/// the body is read by the server-function framework itself. This helper is
/// only useful for extractors that operate on the request head
/// (path/query/headers/etc.).
///
/// The error renderer is fixed to [`ntex::web::DefaultError`]. Apps wired
/// with a custom error renderer should use [`extract_with_err`] and spell
/// the renderer type explicitly, or call `T::from_request(&req, payload)`
/// directly after pulling `req` out of context.
///
/// # Errors
///
/// Returns [`ServerFnErrorErr`] (its
/// `ServerError` variant) if the [`Request`] is missing from
/// context, its request scope has closed, access occurs on another thread,
/// or the extractor itself fails. The future returns it from any poll on
/// another thread or after the scope closed, and can be dropped on any
/// thread.
pub async fn extract<T>() -> Result<T, server_fn::error::ServerFnErrorErr>
where
    T: ntex::web::FromRequest<ntex::web::DefaultError> + 'static,
    T::Error: Display,
{
    extract_with_err::<T, ntex::web::DefaultError>().await
}

/// Like [`extract`] but parameterised over the ntex error renderer.
///
/// Use this when your ntex app uses a non-default error renderer. The
/// renderer must be spelled explicitly because Rust does not support
/// default type parameters on free functions.
///
/// ```no_run
/// use leptos::prelude::*;
/// use leptos_ntex_unofficial::extract_with_err;
///
/// # async fn example() -> Result<(), server_fn::ServerFnError> {
/// let req: ntex::web::HttpRequest =
///     extract_with_err::<_, ntex::web::DefaultError>()
///         .await
///         .map_err(|e| server_fn::ServerFnError::new(e.to_string()))?;
/// let _ = req.path();
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// As for [`extract`].
pub async fn extract_with_err<T, Err>() -> Result<T, server_fn::error::ServerFnErrorErr>
where
    T: ntex::web::FromRequest<Err> + 'static,
    Err: ErrorRenderer,
    <T as ntex::web::FromRequest<Err>>::Error: Display,
{
    let req = use_context::<Request>().ok_or_else(|| {
        ServerFnErrorErr::ServerError(
            "HttpRequest should have been provided via context".to_string(),
        )
    })?;
    // The extractor holds a clone of the native request, so it lives in the
    // request scope beside it.
    let extraction = req
        .beside(|native| {
            let native = native.clone();
            Box::pin(async move {
                let mut payload = Payload::None;
                T::from_request(&native, &mut payload)
                    .await
                    .map_err(|e| ServerFnErrorErr::ServerError(e.to_string()))
            }) as Pin<Box<dyn Future<Output = Result<T, ServerFnErrorErr>>>>
        })
        .map_err(unreadable)?;
    drop(req);
    poll_fn(|cx| extraction.poll_mut(|future| future.as_mut().poll(cx)))
        .await
        .map_err(unreadable)?
}

/// The error of [`extract_with_err`] for an access error of the request.
fn unreadable(error: RequestAccessError) -> ServerFnErrorErr {
    ServerFnErrorErr::ServerError(format!("Cannot access the request for extraction: {error}"))
}
