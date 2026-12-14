use super::render_fixture::{RenderStop, StoppedRender, stopped_render, until_stopped};
use super::*;
use crate::tests::support::root::{NameRule, TempRoot};
use crate::{LeptosRoutes, NtexRouteListing, Request};
use futures::{Stream, channel::mpsc, future::poll_fn};
use leptos::prelude::*;
use leptos_router::{
    SsrMode,
    components::{Route, Router, Routes},
    path,
    static_routes::StaticRoute,
};
use lets_expect::*;
use ntex::web::{App, test};
use std::{
    os::unix::fs::{MetadataExt, symlink},
    pin::Pin,
    sync::{OnceLock, atomic::AtomicUsize},
    task::{Context, Poll},
};

#[derive(Clone, Copy, Debug)]
enum EntryKind {
    NativeSpellings,
    /// The entry `caf\u{e9}.html`, requested first as `cafe\u{301}` and
    /// then as `caf\u{e9}`.
    NormalizedSpellings,
    /// The entry `caf\u{e9}.html`, requested first as `cafe\u{301}`, which
    /// it takes as its name while that generation is pending, and then as
    /// `Cafe\u{301}`. Only a directory that folds case has this entry.
    #[cfg_attr(
        all(test, not(leptos_ntex_case_folding_directory)),
        expect(
            dead_code,
            reason = "only the leaves of a directory that folds case take it"
        )
    )]
    AdoptedPublishedSpelling,
    SeparateLinks,
    HardlinkedLinks,
}
impl EntryKind {
    // The stored entry name and the alias spelling a second request uses.
    fn names(self) -> (&'static str, &'static str) {
        match self {
            EntryKind::NormalizedSpellings | EntryKind::AdoptedPublishedSpelling => {
                ("caf\u{e9}", "cafe\u{301}")
            }
            _ => ("Link", "link"),
        }
    }
}
fn uri(name: &str) -> String {
    format!(
        "/{}",
        percent_encoding::utf8_percent_encode(name, percent_encoding::NON_ALPHANUMERIC)
    )
}
#[derive(Clone, Copy, Debug)]
enum InitialEntry {
    Symlink,
    Missing,
}
struct Signals {
    stop: RenderStop,
    renders: AtomicUsize,
    factories: Mutex<Vec<String>>,
    senders: Mutex<Vec<mpsc::Sender<()>>>,
    active: AtomicUsize,
    cleanups: AtomicUsize,
    closed: futures::task::AtomicWaker,
}
impl Signals {
    fn subscribe(self: &Arc<Self>, name: String) -> Subscription {
        self.factories.lock().unwrap().push(name);
        let (sender, receiver) = mpsc::channel(1);
        self.senders.lock().unwrap().push(sender);
        self.active.fetch_add(1, Ordering::SeqCst);
        Subscription {
            receiver,
            signals: self.clone(),
        }
    }
    async fn close(&self) {
        self.senders.lock().unwrap().clear();
        poll_fn(|cx| {
            self.closed.register(cx.waker());
            if self.active.load(Ordering::SeqCst) == 0
                && self.cleanups.load(Ordering::SeqCst) == self.renders.load(Ordering::SeqCst)
            {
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
}
impl Stream for Subscription {
    type Item = ();
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<()>> {
        Pin::new(&mut self.receiver).poll_next(cx)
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
                    signals.renders.fetch_add(1, Ordering::SeqCst);
                    let cleanup = signals.clone();
                    on_cleanup(move || {
                        cleanup.cleanups.fetch_add(1, Ordering::SeqCst);
                        cleanup.closed.wake();
                    });
                    let wait = signals.stop.each();
                    view! {
                        <Suspense fallback=|| "pending">
                            {Suspend::new(async move {
                                if let Some(wait) = wait {
                                    wait.pass().await;
                                }
                                format!("accepted-route:{path}")
                            })}
                        </Suspense>
                    }
                }/>
        </Routes></Router>
    }
}
fn listings() -> Vec<NtexRouteListing> {
    static LISTINGS: OnceLock<Vec<NtexRouteListing>> = OnceLock::new();
    LISTINGS
        .get_or_init(|| crate::generate_route_list(shell))
        .clone()
}
/// The request whose route a page shows.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Shown {
    TheFirstRequest,
    TheSecondRequest,
}
/// The request whose route `page` shows, of the requests for `first_uri`
/// and `second_uri`.
fn shown(page: &str, first_uri: &str, second_uri: &str) -> Shown {
    match (
        page.contains(&format!("accepted-route:{first_uri}")),
        page.contains(&format!("accepted-route:{second_uri}")),
    ) {
        (true, false) => Shown::TheFirstRequest,
        (false, true) => Shown::TheSecondRequest,
        _ => panic!(
            "the page {page:?} shows not exactly one of the routes {first_uri} and {second_uri}"
        ),
    }
}
#[derive(Debug, PartialEq)]
struct Observation {
    registered_waiters: usize,
    pending_work: usize,
    active_before_close: usize,
    metadata_publications: usize,
    named_artifacts: usize,
    statuses: [StatusCode; 2],
    /// Whose route the body of the response to each request shows.
    bodies: [Shown; 2],
    /// Whose route the file of the spelling of each request shows.
    saved: [Shown; 2],
    responses_equal: bool,
    renders: usize,
    factories: Vec<String>,
    active: usize,
    cleanups: usize,
    entries_regular: bool,
    seed_unchanged: bool,
}
fn observe(rule: NameRule, kind: EntryKind, initial: InitialEntry) -> Observation {
    let routes = listings();
    crate::tests::support::runtime::run(move || async move {
        let root = TempRoot::with_name_rule("pending_static_entry", rule);
        fs::create_dir_all(&*root).unwrap();
        fs::write(root.join("seed.html"), "seed-original").unwrap();
        fs::create_dir(root.join(METADATA_DIRECTORY)).unwrap();
        fs::write(
            root.join(metadata_name(Path::new("seed.html"))),
            "invalid-metadata",
        )
        .unwrap();
        let (stored, alias_name) = kind.names();
        let stored_entry = root.join(format!("{stored}.html"));
        if matches!(initial, InitialEntry::Symlink) {
            symlink("seed.html", &stored_entry).unwrap();
        }
        let second_name = match kind {
            EntryKind::NativeSpellings
            | EntryKind::NormalizedSpellings
            | EntryKind::AdoptedPublishedSpelling => {
                // Where the directory matches names byte for byte, the alias
                // names an entry of its own.
                if rule == NameRule::Exact && matches!(initial, InitialEntry::Symlink) {
                    symlink("seed.html", root.join(format!("{alias_name}.html"))).unwrap();
                }
                alias_name
            }
            EntryKind::SeparateLinks => {
                symlink("seed.html", root.join("Other.html")).unwrap();
                "Other"
            }
            EntryKind::HardlinkedLinks => {
                fs::hard_link(&stored_entry, root.join("Other.html")).unwrap();
                let first = fs::symlink_metadata(&stored_entry).unwrap();
                let second = fs::symlink_metadata(root.join("Other.html")).unwrap();
                assert!(
                    first.is_symlink() && second.is_symlink(),
                    "hardlink fixture must preserve symlink kind"
                );
                assert_eq!(
                    (first.dev(), first.ino()),
                    (second.dev(), second.ino()),
                    "hardlinked symlinks must share an inode"
                );
                assert_eq!(
                    fs::read_dir(&*root)
                        .unwrap()
                        .filter_map(Result::ok)
                        .filter(|entry| matches!(
                            entry.file_name().to_str(),
                            Some("Link.html" | "Other.html")
                        ))
                        .count(),
                    2,
                    "hardlinks remain two separately named entries"
                );
                "Other"
            }
        };
        if matches!(initial, InitialEntry::Missing) {
            assert!(matches!(kind, EntryKind::NativeSpellings));
        }
        if matches!(kind, EntryKind::AdoptedPublishedSpelling) {
            assert!(rule == NameRule::Folding);
        }
        // The spellings of Unicode normalization request the alias first,
        // so the key of the first work has the stored and the published
        // spelling.
        let (first_name, second_name) = match kind {
            EntryKind::NormalizedSpellings => (alias_name, stored),
            EntryKind::AdoptedPublishedSpelling => (alias_name, "Cafe\u{301}"),
            _ => (stored, second_name),
        };
        let publications = Arc::new(AtomicUsize::new(0));
        let first_publication = publications.clone();
        let _first_publication = crate::checkpoint::arm_blocking(
            crate::checkpoint::BlockingStep::MetadataCommitted,
            crate::checkpoint::Key::Path(root.join(format!("{first_name}.html"))),
            crate::checkpoint::BlockingAction::Run(Box::new(move || {
                first_publication.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })),
        );
        let second_publication = publications.clone();
        let _second_publication = crate::checkpoint::arm_blocking(
            crate::checkpoint::BlockingStep::MetadataCommitted,
            crate::checkpoint::Key::Path(root.join(format!("{second_name}.html"))),
            crate::checkpoint::BlockingAction::Run(Box::new(move || {
                second_publication.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })),
        );
        let (stop, StoppedRender { started, release }) = stopped_render();
        let signals = Arc::new(Signals {
            stop,
            renders: AtomicUsize::new(0),
            factories: Mutex::new(Vec::new()),
            senders: Mutex::new(Vec::new()),
            active: AtomicUsize::new(0),
            cleanups: AtomicUsize::new(0),
            closed: Default::default(),
        });
        let _close = CloseSubscriptions(signals.clone());
        let context = signals.clone();
        let runtime = routes[0].runtime.clone();
        let options = LeptosOptions::builder()
            .output_name("pending_static_entry")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let app = test::init_service(
            App::new()
                .with_config(ntex::web::WebAppConfig::new().set_value(options))
                .leptos_routes_with_context(
                    routes,
                    move || provide_context(context.clone()),
                    shell,
                ),
        )
        .await;
        let first_uri = uri(first_name);
        let first_response = async {
            let response =
                test::call_service(&app, test::TestRequest::with_uri(&first_uri).to_request())
                    .await;
            (response.status(), test::read_body(response).await.to_vec())
        };
        let mut first_response = Box::pin(first_response);
        until_stopped(
            "the first render reaches its pending gate before publication",
            &mut first_response,
            started,
        )
        .await;
        if matches!(kind, EntryKind::AdoptedPublishedSpelling) {
            // While the first generation is pending, the entry takes the
            // spelling that generation will publish under.
            let adopted = root.join(format!("{first_name}.html"));
            fs::rename(&stored_entry, root.join(".leptos-adopt.tmp")).unwrap();
            fs::rename(root.join(".leptos-adopt.tmp"), &adopted).unwrap();
            let listed = fs::read_dir(&*root)
                .unwrap()
                .filter_map(Result::ok)
                .map(|entry| entry.file_name())
                .find(|name| name.to_str() == Some(&format!("{first_name}.html")));
            assert!(listed.is_some(), "entry must list the adopted spelling");
        }
        let second_uri = uri(second_name);
        let second_response = async {
            let response =
                test::call_service(&app, test::TestRequest::with_uri(&second_uri).to_request())
                    .await;
            (response.status(), test::read_body(response).await.to_vec())
        };
        let mut responses = Box::pin(futures::future::join(first_response, second_response));
        let canonical_root = root.canonicalize().unwrap();
        // The listing is shared with the other leaves of this file, so only
        // the works below this root count; one work may be registered under
        // more than one spelling.
        let waiting = runtime.until(|works| works.below(&canonical_root).callers() == 2);
        let (registered_waiters, pending_work) = match crate::tests::support::runtime::within(
            "both requests wait for a generation of the entry",
            futures::future::select(responses.as_mut(), std::pin::pin!(waiting)),
        )
        .await
        {
            futures::future::Either::Left(_) => panic!("SSR cannot finish before gate release"),
            futures::future::Either::Right((works, _)) => {
                let works = works.below(&canonical_root);
                (works.callers(), works.open.len())
            }
        };
        match initial {
            InitialEntry::Symlink => assert!(
                fs::symlink_metadata(root.join(format!("{first_name}.html")))
                    .unwrap()
                    .is_symlink(),
                "first publication must remain gated through second admission"
            ),
            InitialEntry::Missing => {
                for name in [stored, alias_name] {
                    assert_eq!(
                        fs::symlink_metadata(root.join(format!("{name}.html")))
                            .unwrap_err()
                            .kind(),
                        io::ErrorKind::NotFound,
                        "publication must remain gated through second admission"
                    );
                }
            }
        }
        let _ = release.send(());
        let ((first_status, first_body), (second_status, second_body)) = responses.await;
        let active_before_close = signals.active.load(Ordering::SeqCst);
        signals.close().await;
        let first_saved = fs::read_to_string(root.join(format!("{first_name}.html"))).unwrap();
        let second_saved = fs::read_to_string(root.join(format!("{second_name}.html"))).unwrap();
        let mut factories = signals.factories.lock().unwrap().clone();
        factories.sort();
        let first_body = String::from_utf8_lossy(&first_body);
        let second_body = String::from_utf8_lossy(&second_body);
        Observation {
            registered_waiters,
            pending_work,
            active_before_close,
            metadata_publications: publications.load(Ordering::SeqCst),
            named_artifacts: fs::read_dir(&*root)
                .unwrap()
                .filter_map(Result::ok)
                .filter(|entry| {
                    [stored, alias_name, "Other"]
                        .iter()
                        .any(|name| entry.file_name().to_str() == Some(&format!("{name}.html")))
                })
                .count(),
            statuses: [first_status, second_status],
            bodies: [
                shown(&first_body, &first_uri, &second_uri),
                shown(&second_body, &first_uri, &second_uri),
            ],
            saved: [
                shown(&first_saved, &first_uri, &second_uri),
                shown(&second_saved, &first_uri, &second_uri),
            ],
            responses_equal: first_body == second_body,
            renders: signals.renders.load(Ordering::SeqCst),
            factories,
            active: signals.active.load(Ordering::SeqCst),
            cleanups: signals.cleanups.load(Ordering::SeqCst),
            entries_regular: [first_name, second_name].iter().all(|name| {
                fs::symlink_metadata(root.join(format!("{name}.html")))
                    .unwrap()
                    .is_file()
            }),
            seed_unchanged: fs::read_to_string(root.join("seed.html")).unwrap() == "seed-original",
        }
    })
}
/// Two generations, one for each request: `factories` holds the names that
/// the subscriptions of the two generations were made for, in order.
fn two_generations(factories: [&str; 2]) -> Observation {
    Observation {
        registered_waiters: 2,
        pending_work: 2,
        active_before_close: 2,
        metadata_publications: 2,
        named_artifacts: 2,
        statuses: [StatusCode::OK; 2],
        bodies: [Shown::TheFirstRequest, Shown::TheSecondRequest],
        saved: [Shown::TheFirstRequest, Shown::TheSecondRequest],
        responses_equal: false,
        renders: 2,
        factories: factories.map(String::from).to_vec(),
        active: 0,
        cleanups: 2,
        entries_regular: true,
        seed_unchanged: true,
    }
}
lets_expect! {
    expect(observe(rule, kind, initial)) as pending_static_entry_identity {
        let rule = NameRule::Exact;
        let kind = EntryKind::NativeSpellings;
        let initial = InitialEntry::Symlink;
        to runs_a_generation_for_each_spelling { equal(two_generations(["Link", "link"])) }
        when final_entry_does_not_exist {
            let initial = InitialEntry::Missing;
            to runs_a_generation_for_each_spelling { equal(two_generations(["Link", "link"])) }
        }
        when the_spellings_differ_in_unicode_normalization {
            let kind = EntryKind::NormalizedSpellings;
            to runs_a_generation_for_each_spelling {
                equal(two_generations(["cafe\u{301}", "caf\u{e9}"]))
            }
        }
        when separate_symlinks_have_one_target {
            let kind = EntryKind::SeparateLinks;
            to preserves_independent_generation { equal(two_generations(["Link", "Other"])) }
        }
        when symlink_entries_are_hardlinked {
            let kind = EntryKind::HardlinkedLinks;
            to preserves_independent_generation { equal(two_generations(["Link", "Other"])) }
        }
    }
}

/// The leaves that need a directory with [`NameRule::Folding`]. They
/// compile with `--cfg leptos_ntex_case_folding_directory` and take their
/// directories in the directory that
/// [`crate::tests::support::root::CASE_FOLDING_DIRECTORY_VARIABLE`] names.
#[cfg(all(test, unix, leptos_ntex_case_folding_directory))]
mod in_a_directory_that_folds_case {
    use super::*;

    /// One generation for both requests, whose subscription was made for
    /// `factory`.
    fn one_generation(factory: &str) -> Observation {
        Observation {
            registered_waiters: 2,
            pending_work: 1,
            active_before_close: 1,
            metadata_publications: 1,
            named_artifacts: 1,
            statuses: [StatusCode::OK; 2],
            bodies: [Shown::TheFirstRequest; 2],
            saved: [Shown::TheFirstRequest; 2],
            responses_equal: true,
            renders: 1,
            factories: vec![factory.to_owned()],
            active: 0,
            cleanups: 1,
            entries_regular: true,
            seed_unchanged: true,
        }
    }

    lets_expect! {
        expect(observe(rule, kind, initial)) as pending_static_entry_identity {
            let rule = NameRule::Folding;
            let kind = EntryKind::NativeSpellings;
            let initial = InitialEntry::Symlink;
            to shares_one_generation_before_publication { equal(one_generation("Link")) }
            when final_entry_does_not_exist {
                let initial = InitialEntry::Missing;
                to shares_work_and_publication_for_native_aliases { equal(one_generation("Link")) }
            }
            when the_spellings_differ_in_unicode_normalization {
                let kind = EntryKind::NormalizedSpellings;
                to joins_the_generation_by_the_name_of_the_entry {
                    equal(one_generation("cafe\u{301}"))
                }
            }
            when the_entry_adopts_the_published_spelling {
                let kind = EntryKind::AdoptedPublishedSpelling;
                to joins_the_generation_by_the_published_spelling {
                    equal(one_generation("cafe\u{301}"))
                }
            }
        }
    }
}
