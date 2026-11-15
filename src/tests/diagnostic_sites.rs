//! What the places of the library that report a diagnostic write, and what
//! their callers get whatever the sink of the diagnostic does.
//!
//! With `tracing`, a leaf records the events of a site with a subscriber of
//! its thread, which [`run`] makes the default of the thread of the run too.
//! Without it, each site runs in a child process of this binary whose
//! stderr the leaf reads, or closes before the child starts.

use crate::diag::{self, Level};
use leptos::prelude::{Owner, provide_context};
use lets_expect::lets_expect;
use ntex::http::header;
use ntex::web::{App, test};
use server_fn::response::{Res, TryRes};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

/// A place of the library that reports a diagnostic, reached with the input
/// that makes it report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Site {
    /// `unsupported_ssr_mode_route` builds the route of `GET` for
    /// `SsrMode::Async`.
    UnsupportedSsrModeRoute,
    /// `redirect` to `/target\n`, with a request and response options in
    /// context.
    RedirectToAnInvalidPath,
    /// `redirect` to `/target`, with a request whose scope is closed.
    RedirectWithAClosedScope,
    /// `redirect` to `/target`, without a request or response options in
    /// context.
    RedirectWithoutContexts,
    /// `Res::content_type` of `text/html\n` on a server function response.
    ServerFnContentType,
    /// `Res::redirect` to `/target\n` on a server function response.
    ServerFnRedirect,
    /// `Registry::register` of two types of [`Taken`] in a registry of its
    /// own.
    ServerFnReplaced,
    /// `generate_route_list` of an app whose only route is the static segment
    /// `a%41b`.
    UnlistedRoute,
    /// The handler of server functions for [`ChangedElsewhere`], whose
    /// middleware changes the response on another thread.
    ServerFnUnavailableResponse,
}

const SITES: [Site; 9] = [
    Site::UnsupportedSsrModeRoute,
    Site::RedirectToAnInvalidPath,
    Site::RedirectWithAClosedScope,
    Site::RedirectWithoutContexts,
    Site::ServerFnContentType,
    Site::ServerFnRedirect,
    Site::ServerFnReplaced,
    Site::UnlistedRoute,
    Site::ServerFnUnavailableResponse,
];

/// What the caller of `site` gets.
fn reach(site: Site) -> String {
    match site {
        Site::UnsupportedSsrModeRoute => {
            let status = run(|| async {
                let route = crate::render::unsupported_ssr_mode_route::<(), ()>(
                    leptos_router::Method::Get,
                    &leptos_router::SsrMode::Async,
                );
                let app = test::init_service(App::new().route("/", route.into_route())).await;
                test::call_service(&app, test::TestRequest::with_uri("/").to_request())
                    .await
                    .status()
            });
            format!("GET answered {}", status.as_u16())
        }
        Site::RedirectToAnInvalidPath => redirected("/target\n", Contexts::Open),
        Site::RedirectWithAClosedScope => redirected("/target", Contexts::OfAClosedScope),
        Site::RedirectWithoutContexts => redirected("/target", Contexts::Absent),
        Site::ServerFnContentType => {
            server_fn_response(|response| Res::content_type(response, "text/html\n"))
        }
        Site::ServerFnRedirect => {
            server_fn_response(|response| Res::redirect(response, "/target\n"))
        }
        Site::ServerFnReplaced => {
            let collected = crate::server_fn::registry::Collected::of([]);
            let registry = collected.registry();
            registry.register::<Taken<0>>();
            registry.register::<Taken<1>>();
            format!("paths {:?}", registry.paths())
        }
        Site::UnlistedRoute => {
            let listings = crate::generate_route_list(unlisted_app);
            format!("{} listings", listings.len())
        }
        Site::ServerFnUnavailableResponse => changed_elsewhere_answer(),
    }
}

/// A server-function middleware that calls `Res::redirect` on the response
/// of the service it wraps on another thread and returns that response.
struct ChangesElsewhere;
struct ChangingElsewhere(
    server_fn::middleware::BoxedService<crate::NtexRequest, crate::NtexServerResponse>,
);

impl server_fn::middleware::Service<crate::NtexRequest, crate::NtexServerResponse>
    for ChangingElsewhere
{
    fn run(
        &mut self,
        req: crate::NtexRequest,
        _ser: fn(server_fn::error::ServerFnErrorErr) -> bytes::Bytes,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = crate::NtexServerResponse> + Send>>
    {
        let answer = self.0.run(req);
        Box::pin(async move {
            let mut response = answer.await;
            std::thread::spawn(move || {
                response.redirect("/next");
                response
            })
            .join()
            .expect("the other thread returns the response")
        })
    }
}

impl server_fn::middleware::Layer<crate::NtexRequest, crate::NtexServerResponse>
    for ChangesElsewhere
{
    fn layer(
        &self,
        inner: server_fn::middleware::BoxedService<crate::NtexRequest, crate::NtexServerResponse>,
    ) -> server_fn::middleware::BoxedService<crate::NtexRequest, crate::NtexServerResponse> {
        server_fn::middleware::BoxedService::new(inner.ser, ChangingElsewhere(inner))
    }
}

#[leptos::server(name = ChangedElsewhere, prefix = "/diagnostic_sites", endpoint = "changed_elsewhere", server = crate::NtexServerFnBackend)]
#[middleware(ChangesElsewhere)]
async fn changed_elsewhere() -> Result<(), leptos::prelude::ServerFnError> {
    Ok(())
}

/// The status, `Cache-Control` and body of the answer of the handler of
/// server functions to a call of [`ChangedElsewhere`].
fn changed_elsewhere_answer() -> String {
    use server_fn::ServerFn;
    crate::register_explicit::<ChangedElsewhere>();
    let (status, cache_control, body) = run(|| async {
        let app = test::init_service(
            App::new().route("/diagnostic_sites/{tail}*", crate::handle_server_fns()),
        )
        .await;
        let request = test::TestRequest::post()
            .uri(ChangedElsewhere::PATH)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .to_request();
        let response = test::call_service(&app, request).await;
        let status = response.status().as_u16();
        let cache_control = response.headers().get(header::CACHE_CONTROL).cloned();
        (status, cache_control, test::read_body(response).await)
    });
    format!("POST answered {status}, Cache-Control {cache_control:?}, body {body:?}")
}

/// An app whose only route is the static segment `a%41b`, whose canonical
/// spelling is `aAb`.
fn unlisted_app() -> impl leptos::IntoView {
    use leptos::prelude::*;
    use leptos_router::{
        StaticSegment,
        components::{Route, Router, Routes},
    };
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route path=StaticSegment("a%41b") view=|| "page" />
            </Routes>
        </Router>
    }
}

/// A server function at `/diagnostic_sites/taken` that takes `POST`; each
/// `N` is a type of its own.
#[derive(Clone, server_fn::serde::Serialize, server_fn::serde::Deserialize)]
#[serde(crate = "server_fn::serde")]
struct Taken<const N: usize> {}

impl<const N: usize> server_fn::ServerFn for Taken<N> {
    const PATH: &'static str = "/diagnostic_sites/taken";
    type Client = server_fn::client::browser::BrowserClient;
    type Server = crate::NtexServerFnBackend;
    type Protocol = server_fn::Http<server_fn::codec::PostUrl, server_fn::codec::Json>;
    type Output = ();
    type Error = server_fn::error::ServerFnError;
    type InputStreamError = server_fn::error::ServerFnError;
    type OutputStreamError = server_fn::error::ServerFnError;

    async fn run_body(self) -> Result<(), server_fn::error::ServerFnError> {
        Ok(())
    }
}

/// The contexts in which `redirect` runs.
#[derive(Clone, Copy)]
enum Contexts {
    /// A request of an open scope and response options.
    Open,
    /// A request whose scope is closed, and response options.
    OfAClosedScope,
    /// Neither.
    Absent,
}

/// The fields of the response options after `redirect(path)` in `contexts`.
fn redirected(path: &str, contexts: Contexts) -> String {
    let scope = crate::RequestScope::new();
    let http = test::TestRequest::with_uri("/").to_http_request();
    let request = crate::Request::new(&http);
    let options = crate::ResponseOptions::default();
    let scope = match contexts {
        Contexts::OfAClosedScope => {
            drop(scope);
            None
        }
        Contexts::Open | Contexts::Absent => Some(scope),
    };
    let owner = Owner::new();
    owner.with(|| {
        if !matches!(contexts, Contexts::Absent) {
            provide_context(request);
            provide_context(options.clone());
        }
        crate::redirect(path);
    });
    drop(owner);
    drop(scope);
    let parts = options
        .snapshot()
        .expect("redirect leaves the options open");
    format!(
        "Location {:?}, status {:?}, client redirect header {}",
        parts.headers.get(header::LOCATION),
        parts.status,
        parts
            .headers
            .contains_key(server_fn::redirect::REDIRECT_HEADER),
    )
}

/// The status and headers of a `200` server function response with
/// `Content-Type: text/plain` after `change`.
fn server_fn_response(change: impl FnOnce(&mut crate::NtexServerResponse)) -> String {
    let _scope = crate::RequestScope::new();
    let mut response =
        <crate::NtexServerResponse as TryRes<server_fn::error::ServerFnError>>::try_from_string(
            "text/plain",
            String::new(),
        )
        .expect("a server function text response");
    change(&mut response);
    let response = response.take();
    format!(
        "status {}, Content-Type {:?}, Location {:?}",
        response.status().as_u16(),
        response.headers().get(header::CONTENT_TYPE),
        response.headers().get(header::LOCATION),
    )
}

/// `support::runtime::run` with the default subscriber of tracing of the
/// calling thread as the default of the thread of the run.
fn run<T, F>(make: impl FnOnce() -> F + Send + 'static) -> T
where
    F: std::future::Future<Output = T> + 'static,
    T: Send + 'static,
{
    #[cfg(all(test, feature = "tracing"))]
    let make = {
        let dispatch = tracing::dispatcher::get_default(Clone::clone);
        move || {
            let installed = tracing::dispatcher::set_default(&dispatch);
            let future = make();
            async move {
                let _installed = installed;
                future.await
            }
        }
    };
    super::support::runtime::run(make)
}

/// [`reach`] of `site`, or `panicked` when a panic left it.
fn outcome_of(site: Site) -> String {
    match catch_unwind(AssertUnwindSafe(|| reach(site))) {
        Ok(outcome) => outcome,
        Err(payload) => {
            drop(payload);
            "panicked".to_owned()
        }
    }
}

/// What `diag::report` at `level` gives its caller when building the message
/// panics.
fn reported_with_a_panicking_message(level: Level) -> &'static str {
    let reported = catch_unwind(|| {
        diag::report(level, || resume_unwind(Box::new("the message failed")));
    });
    match reported {
        Ok(()) => "returned",
        Err(payload) => {
            drop(payload);
            "panicked"
        }
    }
}

lets_expect! {
    expect(reported_with_a_panicking_message(level)) as a_diagnostic_whose_message_panics {
        let level = Level::Warn;

        to returns_to_its_caller { equal("returned") }

        when it_is_an_error {
            let level = Level::Error;
            to returns_to_its_caller { equal("returned") }
        }
    }
}

#[cfg(all(test, feature = "tracing"))]
use tracing_sink::{Subscriber, under};

#[cfg(all(test, feature = "tracing"))]
mod tracing_sink {
    use super::{Site, outcome_of};
    use std::sync::{Arc, Mutex};

    /// The subscriber of the thread of a leaf.
    #[derive(Clone, Copy, Debug)]
    pub(super) enum Subscriber {
        /// Records each event as `<LEVEL> <target> <message>`.
        Recording,
        /// Panics in `event`, without running the panic hook.
        PanickingInEvent,
    }

    struct Installed {
        events: Arc<Mutex<Vec<String>>>,
        kind: Subscriber,
    }

    /// The `message` field of an event.
    struct Message(String);

    impl tracing::field::Visit for Message {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                self.0 = format!("{value:?}");
            }
        }
    }

    impl tracing::Subscriber for Installed {
        fn register_callsite(
            &self,
            _: &'static tracing::Metadata<'static>,
        ) -> tracing::subscriber::Interest {
            tracing::subscriber::Interest::always()
        }
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            if let Subscriber::PanickingInEvent = self.kind {
                std::panic::resume_unwind(Box::new("the subscriber failed"));
            }
            let mut message = Message(String::new());
            event.record(&mut message);
            let metadata = event.metadata();
            self.events.lock().unwrap().push(format!(
                "{} {} {}",
                metadata.level(),
                metadata.target(),
                message.0
            ));
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    /// The events that `site` emits on this thread and in its runs under
    /// `subscriber`, and [`outcome_of`] `site`.
    ///
    /// The events are read through the shared vector: while another thread
    /// registers a callsite, `tracing_core` briefly holds every registered
    /// dispatcher, this one included.
    pub(super) fn under(subscriber: Subscriber, site: Site) -> (Vec<String>, String) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let installed = Installed {
            events: events.clone(),
            kind: subscriber,
        };
        let outcome = tracing::subscriber::with_default(installed, || outcome_of(site));
        let events = std::mem::take(&mut *events.lock().unwrap());
        (events, outcome)
    }
}

#[cfg(all(test, feature = "tracing"))]
lets_expect! {
    expect(SITES.map(|site| under(Subscriber::Recording, site).0)) as the_events_of_each_site_under_tracing {
        to are_one_event_of_the_diagnostics_module_with_the_level_and_the_text_of_the_site {
            equal([
                vec!["ERROR leptos_ntex_unofficial::diag unsupported SSR mode Async for this route; serving 500".to_owned()],
                vec!["WARN leptos_ntex_unofficial::diag redirect() called with a path that is not a valid header value; Location not set.".to_owned()],
                vec!["WARN leptos_ntex_unofficial::diag redirect() could not access the current request scope".to_owned()],
                vec!["WARN leptos_ntex_unofficial::diag Couldn't retrieve either Parts or ResponseOptions while trying to redirect().".to_owned()],
                vec![r#"WARN leptos_ntex_unofficial::diag skipped server-fn Content-Type: "text/html\n" is not a valid header value"#.to_owned()],
                vec![r#"WARN leptos_ntex_unofficial::diag skipped server-fn redirect: "/target\n" is not a valid Location header value"#.to_owned()],
                vec!["ERROR leptos_ntex_unofficial::diag two server functions are registered at POST /diagnostic_sites/taken; the one registered last serves it".to_owned()],
                vec![r#"WARN leptos_ntex_unofficial::diag no route is registered for the route path [Static(""), Static("a%41b")]: the static text `a%41b` is not in the canonical spelling of a path, `aAb`, and no request reaches a page at it"#.to_owned()],
                vec!["ERROR leptos_ntex_unofficial::diag the response of the server function at /diagnostic_sites/changed_elsewhere could not be read: request access requires its origin thread; serving 500".to_owned()],
            ])
        }
    }

    expect(SITES.map(|site| under(subscriber, site).1)) as the_outcome_of_each_site_under_tracing {
        let subscriber = Subscriber::Recording;

        to is_what_the_site_gives_its_caller {
            equal([
                "GET answered 500".to_owned(),
                "Location None, status None, client redirect header false".to_owned(),
                "Location None, status None, client redirect header false".to_owned(),
                "Location None, status None, client redirect header false".to_owned(),
                r#"status 200, Content-Type Some("text/plain"), Location None"#.to_owned(),
                r#"status 200, Content-Type Some("text/plain"), Location None"#.to_owned(),
                r#"paths [("/diagnostic_sites/taken", POST)]"#.to_owned(),
                "0 listings".to_owned(),
                r#"POST answered 500, Cache-Control Some("no-store"), body b"""#.to_owned(),
            ])
        }

        when the_subscriber_panics_in_event {
            let subscriber = Subscriber::PanickingInEvent;
            to is_what_the_site_gives_its_caller {
                equal([
                    "GET answered 500".to_owned(),
                    "Location None, status None, client redirect header false".to_owned(),
                    "Location None, status None, client redirect header false".to_owned(),
                    "Location None, status None, client redirect header false".to_owned(),
                    r#"status 200, Content-Type Some("text/plain"), Location None"#.to_owned(),
                    r#"status 200, Content-Type Some("text/plain"), Location None"#.to_owned(),
                    r#"paths [("/diagnostic_sites/taken", POST)]"#.to_owned(),
                    "0 listings".to_owned(),
                    r#"POST answered 500, Cache-Control Some("no-store"), body b"""#.to_owned(),
                ])
            }
        }
    }
}

#[cfg(all(test, not(feature = "tracing")))]
use stderr_sink::{Stderr, in_a_child};

#[cfg(all(test, not(feature = "tracing")))]
mod stderr_sink {
    use super::{SITES, Site, outcome_of};
    use std::io::{BufRead as _, Read as _, Write as _};
    use std::process::{Command, Stdio};

    /// The variable that makes this binary a child that reaches the site it
    /// names.
    const CHILD_SITE: &str = "LEPTOS_NTEX_DIAGNOSTIC_SITE";
    /// The opening of the line in which a child writes its outcome on
    /// stdout.
    const OUTCOME: &str = "outcome: ";

    /// What a leaf does with the stderr of its child.
    #[derive(Clone, Copy, Debug)]
    pub(super) enum Stderr {
        /// Reads it to its end.
        Read,
        /// Closes its reading end before the child starts, so that a write
        /// to it fails.
        ClosedBeforeTheStart,
    }

    /// What a child that reached a site wrote on stderr, and its outcome.
    pub(super) struct Ran {
        pub(super) stderr: Vec<String>,
        pub(super) outcome: Option<String>,
    }

    /// Runs this leaf again in a child process that reaches `site`, with
    /// its stderr as `stderr` says.
    pub(super) fn in_a_child(site: Site, stderr: Stderr) -> Ran {
        if let Some(site) = std::env::var_os(CHILD_SITE) {
            child(&site.to_string_lossy());
        }
        let leaf = std::thread::current()
            .name()
            .expect("libtest names the selected leaf")
            .to_owned();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &leaf, "--nocapture", "--test-threads=1"])
            .env(CHILD_SITE, format!("{site:?}"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn the child");
        let reading = child.stderr.take().unwrap();
        let reader = match stderr {
            Stderr::ClosedBeforeTheStart => {
                drop(reading);
                None
            }
            Stderr::Read => Some(std::thread::spawn(move || {
                let mut text = String::new();
                let _ = { reading }.read_to_string(&mut text);
                text
            })),
        };
        // The child waits for this line, so the reading end of its stderr
        // is already closed when it starts.
        writeln!(child.stdin.take().unwrap(), "start").expect("release the child");
        let mut stdout = String::new();
        child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut stdout)
            .expect("read the child");
        child.wait().expect("wait for the child");
        let stderr = reader
            .map(|reader| reader.join().expect("read stderr"))
            .unwrap_or_default();
        Ran {
            stderr: stderr.lines().map(str::to_owned).collect(),
            outcome: stdout
                .lines()
                .find_map(|line| line.strip_prefix(OUTCOME))
                .map(str::to_owned),
        }
    }

    fn child(site: &str) -> ! {
        let site = SITES
            .into_iter()
            .find(|named| format!("{named:?}") == site)
            .expect("the parent names a site");
        let mut line = String::new();
        std::io::stdin()
            .lock()
            .read_line(&mut line)
            .expect("wait for the parent");
        let outcome = outcome_of(site);
        let mut stdout = std::io::stdout().lock();
        // libtest has already written the name of this leaf without a line
        // break.
        let _ = writeln!(stdout);
        let _ = writeln!(stdout, "{OUTCOME}{outcome}");
        let _ = stdout.flush();
        std::process::exit(0)
    }
}

#[cfg(all(test, not(feature = "tracing")))]
lets_expect! {
    expect(SITES.map(|site| in_a_child(site, Stderr::Read).stderr)) as the_stderr_of_each_site_without_tracing {
        to is_one_line_with_the_label_of_the_level_and_the_text_of_the_site {
            equal([
                vec!["error: unsupported SSR mode Async for this route; serving 500".to_owned()],
                vec!["warning: redirect() called with a path that is not a valid header value; Location not set.".to_owned()],
                vec!["warning: redirect() could not access the current request scope".to_owned()],
                vec!["warning: Couldn't retrieve either Parts or ResponseOptions while trying to redirect().".to_owned()],
                vec![r#"warning: skipped server-fn Content-Type: "text/html\n" is not a valid header value"#.to_owned()],
                vec![r#"warning: skipped server-fn redirect: "/target\n" is not a valid Location header value"#.to_owned()],
                vec!["error: two server functions are registered at POST /diagnostic_sites/taken; the one registered last serves it".to_owned()],
                vec![r#"warning: no route is registered for the route path [Static(""), Static("a%41b")]: the static text `a%41b` is not in the canonical spelling of a path, `aAb`, and no request reaches a page at it"#.to_owned()],
                vec!["error: the response of the server function at /diagnostic_sites/changed_elsewhere could not be read: request access requires its origin thread; serving 500".to_owned()],
            ])
        }
    }

    expect(SITES.map(|site| in_a_child(site, stderr).outcome)) as the_outcome_of_each_site_without_tracing {
        let stderr = Stderr::Read;

        to is_what_the_site_gives_its_caller {
            equal([
                Some("GET answered 500".to_owned()),
                Some("Location None, status None, client redirect header false".to_owned()),
                Some("Location None, status None, client redirect header false".to_owned()),
                Some("Location None, status None, client redirect header false".to_owned()),
                Some(r#"status 200, Content-Type Some("text/plain"), Location None"#.to_owned()),
                Some(r#"status 200, Content-Type Some("text/plain"), Location None"#.to_owned()),
                Some(r#"paths [("/diagnostic_sites/taken", POST)]"#.to_owned()),
                Some("0 listings".to_owned()),
                Some(r#"POST answered 500, Cache-Control Some("no-store"), body b"""#.to_owned()),
            ])
        }

        when a_write_to_stderr_fails {
            let stderr = Stderr::ClosedBeforeTheStart;
            to is_what_the_site_gives_its_caller {
                equal([
                    Some("GET answered 500".to_owned()),
                    Some("Location None, status None, client redirect header false".to_owned()),
                    Some("Location None, status None, client redirect header false".to_owned()),
                    Some("Location None, status None, client redirect header false".to_owned()),
                    Some(r#"status 200, Content-Type Some("text/plain"), Location None"#.to_owned()),
                    Some(r#"status 200, Content-Type Some("text/plain"), Location None"#.to_owned()),
                    Some(r#"paths [("/diagnostic_sites/taken", POST)]"#.to_owned()),
                    Some("0 listings".to_owned()),
                    Some(r#"POST answered 500, Cache-Control Some("no-store"), body b"""#.to_owned()),
                ])
            }
        }
    }
}
