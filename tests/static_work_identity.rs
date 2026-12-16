//! Identity of long-lived static work across filesystem publication.

mod support;

use leptos_ntex_unofficial as adapter;

use futures::{
    Stream,
    channel::{mpsc, oneshot},
};
use leptos::prelude::*;
use leptos_ntex_unofficial::{LeptosRoutes, NtexRouteListing, Request, generate_route_list};
use leptos_router::{
    SsrMode,
    components::{Route, Router, Routes},
    path,
    static_routes::StaticRoute,
};
use lets_expect::*;
use ntex::{
    http::StatusCode,
    web::{App, test},
};
use std::{
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll},
};
use support::{process, root::TempRoot};

/// The name of a site root in the directory that holds it.
const SITE: &str = "site";

/// A site root and the directory that holds it.
struct Root(PathBuf, TempRoot);
impl Root {
    fn new(existing: bool) -> Self {
        Self::in_parent(TempRoot::new("static_work_identity"), existing)
    }
    /// An existing site root in a directory that matches names as `rule`
    /// says.
    #[cfg(unix)]
    fn with_name_rule(rule: support::root::NameRule) -> Self {
        Self::in_parent(TempRoot::with_name_rule("static_work_identity", rule), true)
    }
    fn in_parent(parent: TempRoot, existing: bool) -> Self {
        let path = parent.join(SITE);
        if existing {
            std::fs::create_dir(&path).unwrap();
        }
        Self(path, parent)
    }
}

/// Makes `directory` the current directory of this process.
#[allow(
    clippy::disallowed_methods,
    reason = "this process is a child of support::process that plays one leaf, so no other leaf shares its current directory"
)]
fn enter(directory: &std::path::Path) {
    assert!(
        process::case().is_some(),
        "only a child of support::process changes its current directory"
    );
    std::env::set_current_dir(directory).unwrap();
}

#[derive(Default)]
struct Signals {
    revision: AtomicUsize,
    senders: Mutex<Vec<(String, mpsc::Sender<()>)>>,
    labels: Mutex<Vec<String>>,
    settled: Mutex<Option<oneshot::Sender<()>>>,
    active: AtomicUsize,
    closed: futures::task::AtomicWaker,
}
impl Signals {
    fn subscribe(self: &Arc<Self>, name: String) -> Subscription {
        let (sender, receiver) = mpsc::channel(1);
        self.senders.lock().unwrap().push((name.clone(), sender));
        self.labels.lock().unwrap().push(name);
        self.active.fetch_add(1, Ordering::SeqCst);
        Subscription {
            receiver,
            signals: self.clone(),
            consumed: false,
        }
    }
    async fn close(&self) {
        self.senders.lock().unwrap().clear();
        futures::future::poll_fn(|cx| {
            self.closed.register(cx.waker());
            if self.active.load(Ordering::SeqCst) == 0 {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
    }
}
struct Subscription {
    receiver: mpsc::Receiver<()>,
    signals: Arc<Signals>,
    consumed: bool,
}
impl Stream for Subscription {
    type Item = ();
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<()>> {
        // The adapter next polls this stream after awaiting publication of its
        // consumed event. This acknowledgment cannot run before that event.
        if self.consumed {
            self.consumed = false;
            if let Some(sender) = self.signals.settled.lock().unwrap().take() {
                let _ = sender.send(());
            }
        }
        let result = Pin::new(&mut self.receiver).poll_next(cx);
        if matches!(result, Poll::Ready(Some(()))) {
            self.consumed = true;
        }
        result
    }
}
impl Drop for Subscription {
    fn drop(&mut self) {
        self.signals.active.fetch_sub(1, Ordering::SeqCst);
        self.signals.closed.wake();
    }
}
struct CloseSubscriptions(Arc<Signals>);
impl Drop for CloseSubscriptions {
    fn drop(&mut self) {
        self.0.senders.lock().unwrap().clear();
    }
}

fn shell() -> impl IntoView {
    view! {
        <Router><Routes fallback=|| "missing">
            <Route path=path!("/:page")
                ssr=SsrMode::Static(StaticRoute::new().regenerate(|params| {
                    expect_context::<Arc<Signals>>().subscribe(params.get("page").unwrap())
                }))
                view=|| {
                    let signals = expect_context::<Arc<Signals>>();
                    let path = expect_context::<Request>().with(|request| request.path().to_owned()).unwrap();
                    format!("path:{path};revision:{}", signals.revision.load(Ordering::SeqCst))
                }/>
        </Routes></Router>
    }
}
fn listings() -> Vec<NtexRouteListing> {
    // Generation completes before any subject starts SSR; only this fixture
    // construction is shared. Requests and regeneration remain concurrent.
    static LISTINGS: OnceLock<Vec<NtexRouteListing>> = OnceLock::new();
    LISTINGS.get_or_init(|| generate_route_list(shell)).clone()
}
fn options(root: &Root) -> LeptosOptions {
    options_path(&root.0)
}
fn options_path(root: &std::path::Path) -> LeptosOptions {
    LeptosOptions::builder()
        .output_name("static_work_identity")
        .site_root(root.to_string_lossy().into_owned())
        .build()
}

#[derive(Debug)]
#[allow(
    dead_code,
    reason = "a child prints the fields as the `Debug` text of its observation"
)]
struct RootObservation {
    statuses: [StatusCode; 2],
    bodies: [bool; 2],
    subscriptions: Vec<String>,
}
#[derive(Clone, Copy)]
enum RootSuffix {
    Plain,
    ParentDir,
    #[cfg(unix)]
    ParentSymlink,
}
/// The `Debug` form of the [`RootObservation`] of a child process that plays
/// this leaf, so that a relative site root names a directory of that child.
fn root_identity(relative: bool, existing: bool, suffix: RootSuffix) -> String {
    process::play(|_| process::observed(root_observation(relative, existing, suffix)));
    process::fresh(&process::this_test(), "a current directory of its own").observation
}
fn root_observation(relative: bool, existing: bool, suffix: RootSuffix) -> RootObservation {
    support::runtime::run(move || async move {
        let routes = listings();
        let root = Root::new(existing);
        // A relative site root is one name from the current directory.
        let path = if relative {
            enter(&root.1);
            PathBuf::from(SITE)
        } else {
            root.0.clone()
        };
        // `site` and the directory that it names, where a `..` after a
        // missing name takes back that name.
        let (site, named) = match suffix {
            RootSuffix::Plain => (path.clone(), path.clone()),
            RootSuffix::ParentDir => (path.join("missing/../site"), path.join("site")),
            #[cfg(unix)]
            RootSuffix::ParentSymlink => {
                std::fs::create_dir_all(path.join("actual")).unwrap();
                std::os::unix::fs::symlink("actual", path.join("parent_link")).unwrap();
                (
                    path.join("missing/../parent_link/new_missing_dir"),
                    path.join("parent_link/new_missing_dir"),
                )
            }
        };
        let signals = Arc::new(Signals::default());
        let _close = CloseSubscriptions(signals.clone());
        signals.revision.store(1, Ordering::SeqCst);
        let context = signals.clone();
        let app = test::init_service(
            App::new()
                .with_config(ntex::web::WebAppConfig::new().set_value(options_path(&site)))
                .leptos_routes_with_context(
                    routes,
                    move || provide_context(context.clone()),
                    shell,
                ),
        )
        .await;
        let first =
            test::call_service(&app, test::TestRequest::with_uri("/first").to_request()).await;
        let first_status = first.status();
        let first_body = String::from_utf8(test::read_body(first).await.to_vec()).unwrap();
        std::fs::remove_file(named.join("first.html")).unwrap();
        signals.revision.store(2, Ordering::SeqCst);
        let second =
            test::call_service(&app, test::TestRequest::with_uri("/first").to_request()).await;
        let second_status = second.status();
        let second_body = String::from_utf8(test::read_body(second).await.to_vec()).unwrap();
        let subscriptions = signals.labels.lock().unwrap().clone();
        signals.close().await;
        RootObservation {
            statuses: [first_status, second_status],
            bodies: [
                first_body.contains("path:/first;revision:1"),
                second_body.contains("path:/first;revision:2"),
            ],
            subscriptions,
        }
    })
}
fn one_subscription() -> String {
    format!(
        "{:?}",
        RootObservation {
            statuses: [StatusCode::OK; 2],
            bodies: [true; 2],
            subscriptions: vec!["first".into()],
        }
    )
}

#[derive(Debug, PartialEq)]
struct NamespaceObservation {
    statuses: [StatusCode; 2],
    initial: [bool; 2],
    subscriptions: Vec<String>,
    regenerated: [bool; 2],
    regular_entries: [bool; 2],
    seed_unchanged: bool,
}
/// A metadata entry that exists but cannot be parsed: the HTML is present, yet
/// the paired artifact is damaged and must be rendered again.
fn damaged_metadata(root: &std::path::Path, html_name: &str) {
    let directory = root.join(".leptos-static-metadata");
    let _ = std::fs::create_dir(&directory);
    std::fs::write(directory.join(html_name), "invalid-metadata").unwrap();
}
fn namespace_identity(symlinks: bool) -> NamespaceObservation {
    support::runtime::run(move || async move {
        let routes = listings();
        let root = Root::new(true);
        std::fs::write(root.0.join("seed.html"), "seed-original").unwrap();
        // The target exists but cannot be served as a valid paired artifact.
        // Each requested namespace entry therefore needs public SSR publication.
        damaged_metadata(&root.0, "seed.html");
        if symlinks {
            #[cfg(unix)]
            for name in ["first.html", "second.html"] {
                std::os::unix::fs::symlink("seed.html", root.0.join(name)).unwrap();
            }
        }
        let signals = Arc::new(Signals::default());
        let _close = CloseSubscriptions(signals.clone());
        signals.revision.store(1, Ordering::SeqCst);
        let context = signals.clone();
        let app = test::init_service(
            App::new()
                .with_config(ntex::web::WebAppConfig::new().set_value(options(&root)))
                .leptos_routes_with_context(
                    routes,
                    move || provide_context(context.clone()),
                    shell,
                ),
        )
        .await;
        let first =
            test::call_service(&app, test::TestRequest::with_uri("/first").to_request()).await;
        let first_status = first.status();
        let first_body = String::from_utf8(test::read_body(first).await.to_vec()).unwrap();
        let second =
            test::call_service(&app, test::TestRequest::with_uri("/second").to_request()).await;
        let second_status = second.status();
        let second_body = String::from_utf8(test::read_body(second).await.to_vec()).unwrap();
        let subscriptions = signals.labels.lock().unwrap().clone();
        signals.revision.store(2, Ordering::SeqCst);
        let (sender, settled) = oneshot::channel();
        *signals.settled.lock().unwrap() = Some(sender);
        signals
            .senders
            .lock()
            .unwrap()
            .iter_mut()
            .find(|(name, _)| name == "first")
            .expect("first route must have installed an ISR stream")
            .1
            .try_send(())
            .unwrap();
        settled
            .await
            .expect("first stream must poll after publishing its event");
        let first_saved = std::fs::read_to_string(root.0.join("first.html")).unwrap();
        let second_saved = std::fs::read_to_string(root.0.join("second.html")).unwrap();
        let regular_entries = ["first.html", "second.html"].map(|name| {
            std::fs::symlink_metadata(root.0.join(name))
                .unwrap()
                .is_file()
        });
        let seed_unchanged =
            std::fs::read_to_string(root.0.join("seed.html")).unwrap() == "seed-original";
        signals.close().await;
        NamespaceObservation {
            statuses: [first_status, second_status],
            initial: [
                first_body.contains("path:/first;revision:1"),
                second_body.contains("path:/second;revision:1"),
            ],
            subscriptions,
            regenerated: [
                first_saved.contains("path:/first;revision:2"),
                second_saved.contains("path:/second;revision:1"),
            ],
            regular_entries,
            seed_unchanged,
        }
    })
}
fn independent_entries() -> NamespaceObservation {
    NamespaceObservation {
        statuses: [StatusCode::OK; 2],
        initial: [true; 2],
        subscriptions: vec!["first".into(), "second".into()],
        regenerated: [true; 2],
        regular_entries: [true; 2],
        seed_unchanged: true,
    }
}

lets_expect! {
    expect(root_identity(relative, existing, suffix)) as static_work_root_anchor {
        let suffix = RootSuffix::Plain;
        let relative = true;
        let existing = true;
        to reuses_subscription_after_cache_miss { equal(one_subscription()) }
        when site_root_does_not_exist {
            let existing = false;
            to reuses_subscription_after_publication_creates_root { equal(one_subscription()) }
            when path_crosses_a_missing_parent {
                let suffix = RootSuffix::ParentDir;
                to preserves_parent_directory_resolution { equal(one_subscription()) }
            }
        }
        when site_root_is_absolute {
            let relative = false;
            to reuses_subscription_after_cache_miss { equal(one_subscription()) }
            when site_root_does_not_exist {
                let existing = false;
                to reuses_subscription_after_publication_creates_root { equal(one_subscription()) }
            }
        }
    }
}
#[cfg(unix)]
lets_expect! {
    expect(namespace_identity(symlinks)) as static_work_namespace {
        let symlinks = false;
        to regenerates_only_the_requested_entry { equal(independent_entries()) }
        when final_symlinks_share_one_target {
            let symlinks = true;
            to keeps_publication_and_regeneration_independent { equal(independent_entries()) }
        }
    }
}

#[cfg(unix)]
mod file_alias {
    use super::*;
    use crate::support::root::NameRule;

    impl Signals {
        /// The names of the subscriptions whose stream is not dropped.
        fn live(&self) -> Vec<String> {
            self.senders
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, sender)| !sender.is_closed())
                .map(|(name, _)| name.clone())
                .collect()
        }
    }

    #[derive(Debug, PartialEq)]
    struct Observation {
        statuses: [StatusCode; 2],
        bodies: [bool; 2],
        subscriptions: Vec<String>,
        /// The subscriptions whose stream is not dropped after the second
        /// response.
        live: Vec<String>,
        final_is_regular: bool,
        seed_unchanged: bool,
    }
    /// Both pages published and served, the seed kept, and the
    /// subscriptions made for the names in `subscriptions`, each of them
    /// still live after the second response.
    fn published_with(subscriptions: &[&str]) -> Observation {
        let subscriptions = subscriptions
            .iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>();
        Observation {
            statuses: [StatusCode::OK; 2],
            bodies: [true; 2],
            live: subscriptions.clone(),
            subscriptions,
            final_is_regular: true,
            seed_unchanged: true,
        }
    }
    fn observe(rule: NameRule, symlink: bool, unicode: bool) -> Observation {
        crate::support::runtime::run(move || async move {
            let routes = listings();
            let root = Root::with_name_rule(rule);
            let (stored, alias) = if unicode {
                ("éclair", "e\u{301}clair")
            } else {
                ("First", "first")
            };
            std::fs::write(root.0.join("seed.html"), "seed-original").unwrap();
            if symlink {
                std::os::unix::fs::symlink("seed.html", root.0.join(format!("{stored}.html")))
                    .unwrap();
                damaged_metadata(&root.0, "seed.html");
            } else {
                std::fs::write(
                    root.0.join(format!("{stored}.html")),
                    "initial-invalid-artifact",
                )
                .unwrap();
                damaged_metadata(&root.0, &format!("{stored}.html"));
            }
            // Where the directory folds case, the first request for a
            // symlink takes the alias, which names the symlink too.
            let first_segment = if symlink && rule == NameRule::Folding {
                alias
            } else {
                stored
            };
            let uri = |segment: &str| {
                format!(
                    "/{}",
                    percent_encoding::utf8_percent_encode(
                        segment,
                        percent_encoding::NON_ALPHANUMERIC
                    )
                )
            };
            let first_uri = uri(first_segment);
            let second_uri = uri(alias);
            let signals = Arc::new(Signals::default());
            let _close = CloseSubscriptions(signals.clone());
            signals.revision.store(1, Ordering::SeqCst);
            let context = signals.clone();
            let app = test::init_service(
                App::new()
                    .with_config(ntex::web::WebAppConfig::new().set_value(options(&root)))
                    .leptos_routes_with_context(
                        routes,
                        move || provide_context(context.clone()),
                        shell,
                    ),
            )
            .await;
            let first =
                test::call_service(&app, test::TestRequest::with_uri(&first_uri).to_request())
                    .await;
            let first_status = first.status();
            let first_body = String::from_utf8(test::read_body(first).await.to_vec()).unwrap();
            // Keep the regular HTML present, so the second key can use its
            // canonical spelling. A damaged snapshot alone requires rendering.
            damaged_metadata(&root.0, &format!("{stored}.html"));
            signals.revision.store(2, Ordering::SeqCst);
            let second =
                test::call_service(&app, test::TestRequest::with_uri(&second_uri).to_request())
                    .await;
            let second_status = second.status();
            let second_body = String::from_utf8(test::read_body(second).await.to_vec()).unwrap();
            let subscriptions = signals.labels.lock().unwrap().clone();
            let live = signals.live();
            let final_is_regular = [stored, alias].iter().all(|name| {
                std::fs::symlink_metadata(root.0.join(format!("{name}.html")))
                    .unwrap()
                    .is_file()
            });
            let seed_unchanged =
                std::fs::read_to_string(root.0.join("seed.html")).unwrap() == "seed-original";
            signals.close().await;
            Observation {
                statuses: [first_status, second_status],
                bodies: [
                    first_body.contains(&format!("path:{first_uri};revision:1")),
                    second_body.contains(&format!("path:{second_uri};revision:2")),
                ],
                subscriptions,
                live,
                final_is_regular,
                seed_unchanged,
            }
        })
    }
    lets_expect! {
        expect(observe(rule, symlink, unicode)) as static_work_file_alias {
            let rule = NameRule::Exact;
            let symlink = false;
            let unicode = false;
            to keeps_a_subscription_for_each_spelling { equal(published_with(&["First", "first"])) }
            when alias_uses_decomposed_unicode {
                let unicode = true;
                to keeps_a_subscription_for_each_spelling {
                    equal(published_with(&["éclair", "e\u{301}clair"]))
                }
            }
            when entry_starts_as_symlink {
                let symlink = true;
                to keeps_a_subscription_for_each_spelling_after_replacement {
                    equal(published_with(&["First", "first"]))
                }
                when alias_uses_decomposed_unicode {
                    let unicode = true;
                    to keeps_a_subscription_for_each_spelling_after_replacement {
                        equal(published_with(&["éclair", "e\u{301}clair"]))
                    }
                }
            }
        }
    }

    /// The leaves that need a directory with [`NameRule::Folding`]. They
    /// compile with `--cfg leptos_ntex_case_folding_directory` and take
    /// their directories in the directory that
    /// [`crate::support::root::CASE_FOLDING_DIRECTORY_VARIABLE`] names.
    #[cfg(all(unix, leptos_ntex_case_folding_directory))]
    mod in_a_directory_that_folds_case {
        use super::*;

        lets_expect! {
            expect(observe(rule, symlink, unicode)) as static_work_file_alias {
                let rule = NameRule::Folding;
                let symlink = false;
                let unicode = false;
                to shares_the_existing_regular_entry { equal(published_with(&["First"])) }
                when alias_uses_decomposed_unicode {
                    let unicode = true;
                    to shares_the_existing_regular_entry { equal(published_with(&["éclair"])) }
                }
                when entry_starts_as_symlink {
                    let symlink = true;
                    to retains_the_subscription_after_replacement {
                        equal(published_with(&["first"]))
                    }
                    when alias_uses_decomposed_unicode {
                        let unicode = true;
                        to retains_the_subscription_after_replacement {
                            equal(published_with(&["e\u{301}clair"]))
                        }
                    }
                }
            }
        }
    }
}

#[cfg(unix)]
mod parent_alias {
    use super::*;
    lets_expect! {
        expect(root_identity(true, false, RootSuffix::ParentSymlink)) as static_work_parent_alias {
            to reuses_subscription_after_missing_parent_creation { equal(one_subscription()) }
        }
    }
}

#[cfg(unix)]
mod lookup_error {
    use super::*;
    /// Where the regular file of [`observe`] is.
    #[derive(Clone, Copy)]
    enum Below {
        /// Below the site root, on the path of the page.
        TheSiteRoot,
        /// At the path of the site root.
        AtTheSiteRoot,
    }
    /// The answer to the static route of the page of [`observe`].
    #[derive(Debug, PartialEq)]
    struct Answer {
        /// The status of the answer.
        status: StatusCode,
        /// Whether its body is the view.
        body_is_the_view: bool,
        /// The renders of the view.
        renders: usize,
    }
    /// The [`Answer`] to the static route of a page whose view sets the
    /// status 404, where a regular file is where `file` says.
    fn observe(file: Below) -> Answer {
        crate::support::runtime::run(move || async move {
            let root = Root::new(true);
            let storage = root.0.join("not-a-directory");
            std::fs::write(&storage, "ordinary-file-below-the-site-root").unwrap();
            assert_eq!(
                std::fs::metadata(storage.join("denied.html"))
                    .expect_err("fixture requires lookup through a non-directory")
                    .kind(),
                std::io::ErrorKind::NotADirectory,
                "the fixture requires a lookup through a non-directory below the site root"
            );
            let renders = Arc::new(AtomicUsize::new(0));
            let observed = renders.clone();
            let (site_root, page) = match file {
                Below::TheSiteRoot => (root.0.clone(), "/not-a-directory/denied"),
                Below::AtTheSiteRoot => (storage.clone(), "/denied"),
            };
            let route = NtexRouteListing::new(
                page.into(),
                SsrMode::Static(StaticRoute::new()),
                [leptos_router::Method::Get],
                Vec::new(),
            );
            let app = test::init_service(
                App::new()
                    .with_config(ntex::web::WebAppConfig::new().set_value(options_path(&site_root)))
                    .leptos_routes(vec![route], move || {
                        renders.fetch_add(1, Ordering::SeqCst);
                        expect_context::<leptos_ntex_unofficial::ResponseOptions>()
                            .set_status(StatusCode::NOT_FOUND);
                        "inline-error-with-denied-storage"
                    }),
            )
            .await;
            let response =
                test::call_service(&app, test::TestRequest::with_uri(page).to_request()).await;
            let status = response.status();
            let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
            Answer {
                status,
                body_is_the_view: body.contains("inline-error-with-denied-storage"),
                renders: observed.load(Ordering::SeqCst),
            }
        })
    }
    lets_expect! {
        expect(observe(file)) as static_key_lookup_error {
            let file = Below::TheSiteRoot;
            to preserves_inline_error_rendering { equal(Answer { status: StatusCode::NOT_FOUND, body_is_the_view: true, renders: 1 }) }
            when the_site_root_is_a_regular_file {
                let file = Below::AtTheSiteRoot;
                to answers_500_without_a_render { equal(Answer { status: StatusCode::INTERNAL_SERVER_ERROR, body_is_the_view: false, renders: 0 }) }
            }
        }
    }
}
