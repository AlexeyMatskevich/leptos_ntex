//! Helpers for running [`FromRequest`](ntex::web::FromRequest) extractors
//! inside a server function.

use leptos::context::use_context;
use ntex::http::Payload;
use server_fn::error::ServerFnErrorErr;
use std::{
    fmt::Display,
    future::{Future, poll_fn},
    pin::Pin,
};

use crate::request::{Request, RequestAccessError};

/// Runs an ntex [`FromRequest`](ntex::web::FromRequest) extractor inside a
/// server function.
///
/// Note that ntex extractors that consume the request body will not work here —
/// the body is read by the server-function framework itself. This helper is
/// only useful for extractors that operate on the request head
/// (path/query/headers/etc.).
///
/// The extractor runs with the application state `()`, so `T` implements
/// `FromRequest<()>`; [`extract_with_state`] runs an extractor that needs
/// another application state.
///
/// ```compile_fail,E0277
/// # use leptos_ntex_unofficial::extract;
/// # use ntex::{http::Payload, web::{FromRequest, HttpRequest}};
/// #[derive(Clone)]
/// struct AppState(u32);
///
/// struct Limit(u32);
///
/// impl FromRequest<AppState> for Limit {
///     type Error = std::convert::Infallible;
///
///     async fn from_request(
///         st: &AppState,
///         _: &HttpRequest,
///         _: &mut Payload,
///     ) -> Result<Self, Self::Error> {
///         Ok(Limit(st.0))
///     }
/// }
///
/// async fn limit() -> u32 {
///     extract::<Limit>().await.unwrap().0
/// }
/// ```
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
    T: ntex::web::FromRequest<()> + 'static,
    T::Error: Display,
{
    extract_with_state::<T, ()>(&()).await
}

/// Runs an ntex [`FromRequest`](ntex::web::FromRequest) extractor inside a
/// server function, as [`extract`] does, with the application state `state`.
///
/// The adapter does not pass the state of the ntex application to a server
/// function: the application passes it, for example through the additional
/// context of its routes and `use_context`. The extractor receives a clone of
/// `state`.
///
/// ```no_run
/// # use leptos_ntex_unofficial::extract_with_state;
/// # use ntex::{http::Payload, web::{FromRequest, HttpRequest}};
/// #[derive(Clone)]
/// struct AppState(u32);
///
/// struct Limit(u32);
///
/// impl FromRequest<AppState> for Limit {
///     type Error = std::convert::Infallible;
///
///     async fn from_request(
///         st: &AppState,
///         _: &HttpRequest,
///         _: &mut Payload,
///     ) -> Result<Self, Self::Error> {
///         Ok(Limit(st.0))
///     }
/// }
///
/// async fn limit(state: AppState) -> u32 {
///     extract_with_state::<Limit, _>(&state).await.unwrap().0
/// }
/// ```
///
/// # Errors
///
/// As for [`extract`].
pub async fn extract_with_state<T, St>(state: &St) -> Result<T, ServerFnErrorErr>
where
    T: ntex::web::FromRequest<St> + 'static,
    T::Error: Display,
    St: Clone + 'static,
{
    let req = use_context::<Request>().ok_or_else(|| {
        ServerFnErrorErr::ServerError(
            "HttpRequest should have been provided via context".to_string(),
        )
    })?;
    let state = state.clone();
    // The extractor holds a clone of the native request, so it lives in the
    // request scope beside it.
    let extraction = req
        .beside(|native| {
            let native = native.clone();
            Box::pin(async move {
                let mut payload = Payload::None;
                T::from_request(&state, &native, &mut payload)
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

/// The error of [`extract_with_state`] for an access error of the request.
fn unreadable(error: RequestAccessError) -> ServerFnErrorErr {
    ServerFnErrorErr::ServerError(format!("Cannot access the request for extraction: {error}"))
}
