//! Minimal extractor example for Leptos server functions.
//!
//! This shows how to implement a custom ntex `FromRequest` extractor that
//! reads a session cookie and a value that the application registered, then
//! use it inside a Leptos `#[server]` function through
//! `leptos_ntex_unofficial::extract`.
//!
//! Check it with:
//!
//! ```sh
//! cargo check --example auth_extractor --features cookie
//! ```

use std::{collections::HashMap, fmt};

use leptos::prelude::*;
use leptos_ntex_unofficial::{NtexServerFnBackend, extract, handle_server_fns};
use ntex::{
    SharedCfg,
    http::{HttpMessage, Payload},
    web::{self, App as NtexApp, FromRequest, HttpRequest, WebAppConfig},
};

const SESSION_COOKIE: &str = "session";

#[derive(Clone)]
struct User {
    name: String,
}

// This is an ordinary ntex application value: register it with
// `WebAppConfig::set_value` and read it back from the request while extracting
// the current user.
struct AuthState {
    users_by_session: HashMap<String, User>,
}

impl AuthState {
    fn demo() -> Self {
        Self {
            users_by_session: HashMap::from([(
                "demo-session".to_string(),
                User {
                    name: "Ada".to_string(),
                },
            )]),
        }
    }

    fn user_for_session(&self, session: &str) -> Option<User> {
        self.users_by_session.get(session).cloned()
    }
}

struct CurrentUser(User);

#[derive(Debug)]
enum CurrentUserError {
    MissingCookie,
    MissingState,
    UnknownSession,
}

impl fmt::Display for CurrentUserError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingCookie => write!(f, "missing session cookie"),
            Self::MissingState => write!(f, "auth state is not configured"),
            Self::UnknownSession => write!(f, "unknown session"),
        }
    }
}

// ntex request extractors are types that implement `FromRequest`.
// See: https://ntex.rs/docs/extractors
impl<St> FromRequest<St> for CurrentUser {
    type Error = CurrentUserError;

    async fn from_request(
        _: &St,
        req: &HttpRequest,
        _payload: &mut Payload,
    ) -> Result<Self, Self::Error> {
        let session = req
            .cookie(SESSION_COOKIE)
            .ok_or(CurrentUserError::MissingCookie)?
            .value()
            .to_owned();

        let auth = req
            .app_value::<AuthState>()
            .ok_or(CurrentUserError::MissingState)?;

        auth.user_for_session(&session)
            .map(CurrentUser)
            .ok_or(CurrentUserError::UnknownSession)
    }
}

#[server(
    name = CurrentUserName,
    prefix = "/api",
    endpoint = "current_user_name",
    server = NtexServerFnBackend
)]
async fn current_user_name() -> Result<String, ServerFnError> {
    // This is the Leptos-side use: the adapter calls `CurrentUser::from_request`
    // against the ntex request stored in the server-function context.
    let CurrentUser(user) = extract::<CurrentUser>()
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;

    Ok(user.name)
}

fn main() -> std::io::Result<()> {
    serve(std::net::TcpListener::bind(("127.0.0.1", 3000))?)
}

/// Serves the app on `listener`; `tests/examples.rs` runs it on a port of its own.
pub fn serve(listener: std::net::TcpListener) -> std::io::Result<()> {
    ntex::rt::System::new(
        "leptos-ntex",
        leptos_ntex_unofficial::RequestRuntime::new(ntex::rt::DefaultRuntime),
    )
    .block_on(async move {
        web::server(async |_: &()| {
            NtexApp::new()
                .with_config(WebAppConfig::new().set_value(AuthState::demo()))
                .route("/api/{tail}*", handle_server_fns())
        })
        .listen(listener, SharedCfg::default())?
        .run()
        .await
    })
}
