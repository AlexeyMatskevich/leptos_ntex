//! The states of `ResponseOptions`, open and committed, and where the
//! handlers of the adapter commit the options that they provide.
//!
//! The first subject is one operation on options in each state, through
//! the options or through a clone of them taken before; the probe after it
//! reads, in order, `snapshot`, `is_committed` and a second `commit` of the
//! options, so that the state that the operation left shows in the next
//! operation.
//!
//! The second subject is a request to each entry of the adapter whose
//! application code keeps a clone of the options of its request, after it
//! reads `is_committed`; once the answer arrived, or the static generation
//! returned, each kept clone is read. The pages of `handle_response_inner`
//! and of the routes of the `render_app_*` functions are rendered by one
//! function, `crate::response::render_page`, as is the shell of the file
//! fallback, so a route of `render_app_to_stream` stands for those pages.
//!
//! The third subject is the same request, and what `snapshot` answered
//! when each clone was kept, before the application code wrote there.

use super::*;
use lets_expect::*;
use ntex::http::{
    StatusCode,
    header::{HeaderName, HeaderValue},
};
use ntex::web::App;
use server_fn::ServerFn;
use std::sync::{Arc, Mutex};
use support::{
    http::Call,
    wire::{self, Framing, MemoryPeer, Version},
};

/// The status and the header lines of parts, sorted by name.
type Parts = (Option<u16>, Vec<(String, String)>);

/// The [`Parts`] of the status `status` and the lines `lines`.
fn parts(status: Option<u16>, lines: &[(&str, &str)]) -> Parts {
    (
        status,
        lines
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect(),
    )
}

/// The [`Parts`] of `parts`.
fn parts_of(parts: crate::ResponseParts) -> Parts {
    (
        parts.status.map(|status| status.as_u16()),
        support::http::fields(&parts.headers),
    )
}

/// The state of the options before the operation.
#[derive(Clone, Copy, Debug)]
enum State {
    /// Fresh: nothing was written.
    Fresh,
    /// Open, with the status `418` and the line `x-test: first`.
    Written,
    /// Committed after the writes of [`State::Written`].
    Committed,
}

/// The handle through which the operation goes.
#[derive(Clone, Copy, Debug)]
enum Handle {
    TheOptions,
    /// A clone of the options taken when they were created.
    AClone,
}

/// One operation on the options.
#[derive(Clone, Copy, Debug)]
enum Operation {
    /// `set_status(201)`.
    SetStatus,
    /// `insert_header("x-test", "second")`.
    InsertHeader,
    /// `append_header("x-test", "second")`.
    AppendHeader,
    /// `overwrite` with this status and the line `x-new: 2`.
    Overwrite(Option<StatusCode>),
    Commit,
    Snapshot,
    IsCommitted,
}

/// What the operation returned.
#[derive(Debug, PartialEq)]
enum Returned {
    Nothing,
    Parts(Parts),
    Snapshot(Option<Parts>),
    Committed(bool),
}

/// What the operation returned, and what the probe after it read.
#[derive(Debug, PartialEq)]
struct Observed {
    returned: Returned,
    snapshot: Option<Parts>,
    committed: bool,
    next_commit: Parts,
}

/// [`Observed`] for an operation that returned `returned` and left the
/// options open with `left`.
fn open_with(returned: Returned, left: Parts) -> Observed {
    Observed {
        returned,
        snapshot: Some(left.clone()),
        committed: false,
        next_commit: left,
    }
}

/// [`Observed`] for an operation that returned `returned` and left the
/// options committed.
fn committed(returned: Returned) -> Observed {
    Observed {
        returned,
        snapshot: None,
        committed: true,
        next_commit: parts(None, &[]),
    }
}

/// `operation` through `handle` on options in `state`, then the probe.
fn operated(state: State, handle: Handle, operation: Operation) -> Observed {
    let options = crate::ResponseOptions::default();
    let clone = options.clone();
    if !matches!(state, State::Fresh) {
        options.set_status(StatusCode::IM_A_TEAPOT);
        options.insert_header(
            HeaderName::from_static("x-test"),
            HeaderValue::from_static("first"),
        );
    }
    if matches!(state, State::Committed) {
        let _ = options.commit();
    }
    let target = match handle {
        Handle::TheOptions => &options,
        Handle::AClone => &clone,
    };
    let returned = match operation {
        Operation::SetStatus => {
            target.set_status(StatusCode::CREATED);
            Returned::Nothing
        }
        Operation::InsertHeader => {
            target.insert_header(
                HeaderName::from_static("x-test"),
                HeaderValue::from_static("second"),
            );
            Returned::Nothing
        }
        Operation::AppendHeader => {
            target.append_header(
                HeaderName::from_static("x-test"),
                HeaderValue::from_static("second"),
            );
            Returned::Nothing
        }
        Operation::Overwrite(status) => {
            let mut replacement = crate::ResponseParts {
                status,
                ..Default::default()
            };
            replacement.insert_header(
                HeaderName::from_static("x-new"),
                HeaderValue::from_static("2"),
            );
            target.overwrite(replacement);
            Returned::Nothing
        }
        Operation::Commit => Returned::Parts(parts_of(target.commit())),
        Operation::Snapshot => Returned::Snapshot(target.snapshot().map(parts_of)),
        Operation::IsCommitted => Returned::Committed(target.is_committed()),
    };
    Observed {
        returned,
        snapshot: options.snapshot().map(parts_of),
        committed: options.is_committed(),
        next_commit: parts_of(options.commit()),
    }
}

lets_expect! {
    expect(operated(state, handle, operation)) as an_operation_on_response_options {
        let state = State::Fresh;
        let handle = Handle::TheOptions;
        let operation = Operation::SetStatus;

        to records_the_status { equal(open_with(Returned::Nothing, parts(Some(201), &[]))) }

        when it_inserts_a_header_field {
            let operation = Operation::InsertHeader;
            to records_the_field { equal(open_with(Returned::Nothing, parts(None, &[("x-test", "second")]))) }
        }

        when it_appends_a_header_field {
            let operation = Operation::AppendHeader;
            to records_the_field { equal(open_with(Returned::Nothing, parts(None, &[("x-test", "second")]))) }
        }

        when it_overwrites_the_parts {
            let operation = Operation::Overwrite(Some(StatusCode::ACCEPTED));
            to records_the_replacement { equal(open_with(Returned::Nothing, parts(Some(202), &[("x-new", "2")]))) }
        }

        when it_commits {
            let operation = Operation::Commit;
            to returns_empty_parts_and_leaves_them_committed { equal(committed(Returned::Parts(parts(None, &[])))) }
        }

        when it_takes_a_snapshot {
            let operation = Operation::Snapshot;
            to returns_empty_parts_and_leaves_them_open { equal(open_with(Returned::Snapshot(Some(parts(None, &[]))), parts(None, &[]))) }
        }

        when it_asks_whether_they_are_committed {
            let operation = Operation::IsCommitted;
            to answers_no_and_leaves_them_open { equal(open_with(Returned::Committed(false), parts(None, &[]))) }
        }

        when the_options_hold_writes {
            let state = State::Written;

            to replaces_the_status { equal(open_with(Returned::Nothing, parts(Some(201), &[("x-test", "first")]))) }

            when it_inserts_a_header_field {
                let operation = Operation::InsertHeader;
                to replaces_the_value_of_the_field { equal(open_with(Returned::Nothing, parts(Some(418), &[("x-test", "second")]))) }
            }

            when it_appends_a_header_field {
                let operation = Operation::AppendHeader;
                to keeps_both_values_in_their_order { equal(open_with(Returned::Nothing, parts(Some(418), &[("x-test", "first"), ("x-test", "second")]))) }
            }

            when it_overwrites_the_parts {
                let operation = Operation::Overwrite(Some(StatusCode::ACCEPTED));
                to replaces_the_status_and_drops_the_fields { equal(open_with(Returned::Nothing, parts(Some(202), &[("x-new", "2")]))) }

                when the_replacement_has_no_status {
                    let operation = Operation::Overwrite(None);
                    to clears_the_status_and_drops_the_fields { equal(open_with(Returned::Nothing, parts(None, &[("x-new", "2")]))) }
                }
            }

            when it_commits {
                let operation = Operation::Commit;
                to returns_the_written_parts_and_leaves_them_committed { equal(committed(Returned::Parts(parts(Some(418), &[("x-test", "first")])))) }
            }

            when it_takes_a_snapshot {
                let operation = Operation::Snapshot;
                to returns_the_written_parts_and_leaves_them_open { equal(open_with(Returned::Snapshot(Some(parts(Some(418), &[("x-test", "first")]))), parts(Some(418), &[("x-test", "first")]))) }
            }

            when it_asks_whether_they_are_committed {
                let operation = Operation::IsCommitted;
                to answers_no_and_leaves_them_open { equal(open_with(Returned::Committed(false), parts(Some(418), &[("x-test", "first")]))) }
            }
        }

        when the_options_are_committed {
            let state = State::Committed;

            to does_not_apply_the_status { equal(committed(Returned::Nothing)) }

            when it_inserts_a_header_field {
                let operation = Operation::InsertHeader;
                to does_not_apply_the_field { equal(committed(Returned::Nothing)) }
            }

            when it_appends_a_header_field {
                let operation = Operation::AppendHeader;
                to does_not_apply_the_field { equal(committed(Returned::Nothing)) }
            }

            when it_overwrites_the_parts {
                let operation = Operation::Overwrite(Some(StatusCode::ACCEPTED));
                to does_not_apply_the_replacement { equal(committed(Returned::Nothing)) }
            }

            when it_commits_again {
                let operation = Operation::Commit;
                to returns_empty_parts { equal(committed(Returned::Parts(parts(None, &[])))) }
            }

            when it_takes_a_snapshot {
                let operation = Operation::Snapshot;
                to returns_none { equal(committed(Returned::Snapshot(None))) }
            }

            when it_asks_whether_they_are_committed {
                let operation = Operation::IsCommitted;
                to answers_yes { equal(committed(Returned::Committed(true))) }
            }
        }

        when the_operation_goes_through_a_clone_taken_before {
            let handle = Handle::AClone;

            to records_the_status_in_the_options { equal(open_with(Returned::Nothing, parts(Some(201), &[]))) }

            when it_inserts_a_header_field {
                let operation = Operation::InsertHeader;
                to records_the_field_in_the_options { equal(open_with(Returned::Nothing, parts(None, &[("x-test", "second")]))) }
            }

            when it_appends_a_header_field {
                let operation = Operation::AppendHeader;
                to records_the_field_in_the_options { equal(open_with(Returned::Nothing, parts(None, &[("x-test", "second")]))) }
            }

            when it_overwrites_the_parts {
                let operation = Operation::Overwrite(Some(StatusCode::ACCEPTED));
                to records_the_replacement_in_the_options { equal(open_with(Returned::Nothing, parts(Some(202), &[("x-new", "2")]))) }
            }

            when it_commits {
                let operation = Operation::Commit;
                to leaves_the_options_committed { equal(committed(Returned::Parts(parts(None, &[])))) }
            }

            when it_takes_a_snapshot {
                let operation = Operation::Snapshot;
                to returns_the_parts_of_the_options { equal(open_with(Returned::Snapshot(Some(parts(None, &[]))), parts(None, &[]))) }
            }

            when it_asks_whether_they_are_committed {
                let operation = Operation::IsCommitted;
                to answers_no { equal(open_with(Returned::Committed(false), parts(None, &[]))) }
            }

            when the_options_hold_writes {
                let state = State::Written;

                to replaces_the_status_in_the_options { equal(open_with(Returned::Nothing, parts(Some(201), &[("x-test", "first")]))) }

                when it_inserts_a_header_field {
                    let operation = Operation::InsertHeader;
                    to replaces_the_value_in_the_options { equal(open_with(Returned::Nothing, parts(Some(418), &[("x-test", "second")]))) }
                }

                when it_appends_a_header_field {
                    let operation = Operation::AppendHeader;
                    to keeps_both_values_in_the_options { equal(open_with(Returned::Nothing, parts(Some(418), &[("x-test", "first"), ("x-test", "second")]))) }
                }

                when it_overwrites_the_parts {
                    let operation = Operation::Overwrite(Some(StatusCode::ACCEPTED));
                    to replaces_the_parts_of_the_options { equal(open_with(Returned::Nothing, parts(Some(202), &[("x-new", "2")]))) }
                }

                when it_commits {
                    let operation = Operation::Commit;
                    to returns_the_written_parts_and_leaves_the_options_committed { equal(committed(Returned::Parts(parts(Some(418), &[("x-test", "first")])))) }
                }

                when it_takes_a_snapshot {
                    let operation = Operation::Snapshot;
                    to returns_the_written_parts { equal(open_with(Returned::Snapshot(Some(parts(Some(418), &[("x-test", "first")]))), parts(Some(418), &[("x-test", "first")]))) }
                }

                when it_asks_whether_they_are_committed {
                    let operation = Operation::IsCommitted;
                    to answers_no { equal(open_with(Returned::Committed(false), parts(Some(418), &[("x-test", "first")]))) }
                }
            }

            when the_options_are_committed {
                let state = State::Committed;

                to does_not_apply_the_status { equal(committed(Returned::Nothing)) }

                when it_inserts_a_header_field {
                    let operation = Operation::InsertHeader;
                    to does_not_apply_the_field { equal(committed(Returned::Nothing)) }
                }

                when it_appends_a_header_field {
                    let operation = Operation::AppendHeader;
                    to does_not_apply_the_field { equal(committed(Returned::Nothing)) }
                }

                when it_overwrites_the_parts {
                    let operation = Operation::Overwrite(Some(StatusCode::ACCEPTED));
                    to does_not_apply_the_replacement { equal(committed(Returned::Nothing)) }
                }

                when it_commits_again {
                    let operation = Operation::Commit;
                    to returns_empty_parts { equal(committed(Returned::Parts(parts(None, &[])))) }
                }

                when it_takes_a_snapshot {
                    let operation = Operation::Snapshot;
                    to returns_none { equal(committed(Returned::Snapshot(None))) }
                }

                when it_asks_whether_they_are_committed {
                    let operation = Operation::IsCommitted;
                    to answers_yes { equal(committed(Returned::Committed(true))) }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Where the handlers of the adapter commit the options they provide.
// ---------------------------------------------------------------------------

/// A clone of options kept by application code, with what `is_committed`
/// and `snapshot` answered when it was kept.
type KeptClone = (bool, Option<Parts>, crate::ResponseOptions);

/// The clones of the options that the application code of a request kept.
#[derive(Clone, Default)]
struct Kept(Arc<Mutex<Vec<KeptClone>>>);

impl Kept {
    /// Keeps a clone of the options of the context.
    fn keep(&self) {
        let options =
            use_context::<crate::ResponseOptions>().expect("the entry provides ResponseOptions");
        let snapshot = options.snapshot().map(parts_of);
        self.0
            .lock()
            .unwrap()
            .push((options.is_committed(), snapshot, options));
    }

    /// The kept clones, read now: what `is_committed` answered when each
    /// was kept, and whether each is committed and has no snapshot now.
    fn read(&self) -> Vec<(bool, bool)> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|(before, _, options)| {
                (
                    *before,
                    options.is_committed() && options.snapshot().is_none(),
                )
            })
            .collect()
    }

    /// What `snapshot` answered when each clone was kept.
    fn snapshots(&self) -> Vec<Option<Parts>> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|(_, snapshot, _)| snapshot.clone())
            .collect()
    }
}

/// The status of the answer and whether its body is empty, `None` for a
/// static generation, and [`Kept::read`] once it arrived.
#[derive(Debug, PartialEq)]
struct Seen {
    answer: Option<(u16, bool)>,
    kept: Vec<(bool, bool)>,
}

/// An entry of the adapter whose application code keeps its options.
#[derive(Clone, Copy, Debug)]
enum Entry {
    /// The page of a route of `render_app_to_stream`.
    Page,
    /// That page, with a `<Suspense>` whose resource waits until the head
    /// of the answer arrived; its view keeps the options again and sets
    /// `404` through them.
    SuspendedPage,
    /// The shell of `file_and_error_handler` for a path without a file.
    Shell,
    /// A file that `file_and_error_handler_with_context` finds, kept by
    /// its context callback.
    FoundFile,
    /// That file, for a request that refuses each coding in which it is
    /// stored.
    RefusedFile,
    /// A server function that returns, dispatched by
    /// `handle_server_fns_with_context`.
    ServerFn,
    /// A server function that panics after it kept its options.
    PanickingServerFn,
    /// A WebSocket server function that `handle_server_fns_with_context`
    /// dispatches.
    WebSocket,
    /// A WebSocket server function whose service of
    /// `get_server_fn_service` a handler of the application runs, with
    /// options of its own in the context.
    WebSocketService,
    /// A static route whose render the generation publishes.
    PublishedStatic,
    /// A static route whose render sets `404`, which the generation does
    /// not publish.
    InlineStatic,
    /// That published static route, with a `<Suspense>` whose resource
    /// loads by itself; its view keeps the options again once the resource
    /// loaded.
    SuspendedStatic,
}

#[server(name = KeepsItsOptions, prefix = "/committing", endpoint = "keeps", server = crate::NtexServerFnBackend)]
async fn keeps_its_options() -> Result<(), ServerFnError> {
    expect_context::<Kept>().keep();
    Ok(())
}

#[server(name = KeepsItsOptionsAndPanics, prefix = "/committing", endpoint = "panics", server = crate::NtexServerFnBackend)]
async fn keeps_its_options_and_panics() -> Result<(), ServerFnError> {
    expect_context::<Kept>().keep();
    std::panic::resume_unwind(Box::new("the function panics after it kept its options"))
}

#[server(
    name = KeepsItsOptionsOverWebSocket,
    prefix = "/committing",
    endpoint = "websocket",
    protocol = server_fn::Websocket<server_fn::codec::JsonEncoding, server_fn::codec::JsonEncoding>,
    server = crate::NtexServerFnBackend
)]
async fn keeps_its_options_over_websocket(
    input: server_fn::BoxedStream<String, ServerFnError>,
) -> Result<server_fn::BoxedStream<String, ServerFnError>, ServerFnError> {
    expect_context::<Kept>().keep();
    Ok(input)
}

/// The handler of an application that runs the service of
/// [`KeepsItsOptionsOverWebSocket`] under an Owner of its own, with `kept`
/// and options of its own in its context.
async fn own_handler(
    kept: Kept,
    req: ntex::web::HttpRequest,
    payload: ntex::web::types::Payload,
) -> ntex::web::HttpResponse {
    let mut service =
        crate::get_server_fn_service(req.path(), req.method()).expect("the function is registered");
    let owner = Owner::new();
    owner.with(|| {
        provide_context(kept);
        provide_context(crate::ResponseOptions::default());
    });
    let answer = owner.with(|| {
        leptos::reactive::computed::ScopedFuture::new(
            service.run(crate::NtexRequest::from((req, payload.into_inner()))),
        )
    });
    answer.await.take()
}

/// The status of the answer to a request to `entry` and whether its body is
/// empty, and what
/// [`Kept::read`] gives once it arrived, or once the static generation of
/// `entry` returned.
fn committed_by(entry: Entry) -> Seen {
    support::runtime::run(move || async move {
        let kept = Kept::default();
        let answer = requested(entry, kept.clone()).await;
        Seen {
            answer,
            kept: kept.read(),
        }
    })
}

/// What [`Kept::snapshots`] gives once the answer to a request to `entry`
/// arrived, or once the static generation of `entry` returned.
fn first_read_by(entry: Entry) -> Vec<Option<Parts>> {
    support::runtime::run(move || async move {
        let kept = Kept::default();
        requested(entry, kept.clone()).await;
        kept.snapshots()
    })
}

/// A request to `entry` over a [`MemoryPeer`], whose application code keeps
/// its options in `kept`, and the status of its answer and whether its body
/// is empty; or the static generation of `entry`, and `None`.
async fn requested(entry: Entry, kept: Kept) -> Option<(u16, bool)> {
    if let Entry::PublishedStatic | Entry::InlineStatic | Entry::SuspendedStatic = entry {
        generated(entry, kept).await;
        return None;
    }
    if let Entry::SuspendedPage = entry {
        return Some((suspended(kept).await, false));
    }
    let site = crate::tests::support::root::TempRoot::new("response_options_commit");
    std::fs::write(site.join("hello.txt"), "world!").unwrap();
    let options = LeptosOptions::builder()
        .output_name("response_options_commit")
        .site_root(site.to_string_lossy().into_owned())
        .site_pkg_dir("")
        .build();
    let context = {
        let kept = kept.clone();
        move || provide_context(kept.clone())
    };
    let app = App::new().with_config(ntex::web::WebAppConfig::new().set_value(options));
    let mut peer = match entry {
        Entry::Page => {
            let kept = kept.clone();
            MemoryPeer::serve(app.route(
                "/",
                crate::render_app_to_stream(
                    move || {
                        kept.keep();
                        view! { <p>"page"</p> }
                    },
                    leptos_router::Method::Get,
                ),
            ))
            .await
        }
        Entry::Shell => {
            let kept = kept.clone();
            MemoryPeer::serve(app.route(
                "/{tail}*",
                crate::file_and_error_handler(move |_| {
                    kept.keep();
                    view! { <p>"shell"</p> }
                }),
            ))
            .await
        }
        Entry::FoundFile | Entry::RefusedFile => {
            let kept = kept.clone();
            MemoryPeer::serve(app.route(
                "/{tail}*",
                crate::file_and_error_handler_with_context(
                    move || kept.keep(),
                    |_| view! { <p>"shell"</p> },
                ),
            ))
            .await
        }
        Entry::ServerFn | Entry::PanickingServerFn | Entry::WebSocket => {
            MemoryPeer::serve(app.route(
                "/committing/{tail}*",
                crate::handle_server_fns_with_context(context),
            ))
            .await
        }
        Entry::WebSocketService => {
            let kept = kept.clone();
            MemoryPeer::serve(app.route(
                "/committing/{tail}*",
                ntex::web::get().to(
                    move |req: ntex::web::HttpRequest, payload: ntex::web::types::Payload| {
                        own_handler(kept.clone(), req, payload)
                    },
                ),
            ))
            .await
        }
        Entry::SuspendedPage
        | Entry::PublishedStatic
        | Entry::InlineStatic
        | Entry::SuspendedStatic => {
            unreachable!("answered above")
        }
    };
    let call = match entry {
        Entry::Page => Call::get("/").header("host", "example.test"),
        Entry::Shell => Call::get("/missing.txt").header("host", "example.test"),
        Entry::FoundFile => Call::get("/hello.txt").header("host", "example.test"),
        Entry::RefusedFile => Call::get("/hello.txt")
            .header("host", "example.test")
            .header("accept-encoding", "identity;q=0,*;q=0"),
        Entry::ServerFn => Call::post(KeepsItsOptions::PATH)
            .header("host", "example.test")
            .header("content-type", "application/x-www-form-urlencoded"),
        Entry::PanickingServerFn => Call::post(KeepsItsOptionsAndPanics::PATH)
            .header("host", "example.test")
            .header("content-type", "application/x-www-form-urlencoded"),
        Entry::WebSocket | Entry::WebSocketService => {
            support::ws::handshake(KeepsItsOptionsOverWebSocket::PATH)
        }
        Entry::SuspendedPage
        | Entry::PublishedStatic
        | Entry::InlineStatic
        | Entry::SuspendedStatic => {
            unreachable!("answered above")
        }
    };
    peer.send(&wire::request(
        &call,
        Version::Http11,
        Framing::ContentLength,
    ));
    let response = peer.response(&call).await;
    let empty = match response.body {
        wire::Body::Complete(body) => body.is_empty(),
        wire::Body::Forbidden => true,
    };
    Some((response.head.status, empty))
}

/// A GET of the page of [`Entry::SuspendedPage`], served in process: the
/// resource of its `<Suspense>` is released once the head of the answer
/// arrived, and the body is read to its end; the status of the answer then.
/// The view of the fragment keeps the options in `kept` on its first run
/// only, since the render may run it again once the resource resolved.
async fn suspended(kept: Kept) -> u16 {
    let (release, released) = futures::channel::oneshot::channel::<()>();
    let released = Arc::new(Mutex::new(Some(released)));
    let first_run = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let page = {
        let kept = kept.clone();
        move || {
            kept.keep();
            let resource = {
                let released = Arc::clone(&released);
                Resource::new(
                    || (),
                    move |_| {
                        let released = released.lock().unwrap().take();
                        async move {
                            if let Some(released) = released {
                                let _ = released.await;
                            }
                        }
                    },
                )
            };
            let kept = kept.clone();
            let first_run = Arc::clone(&first_run);
            view! {
                <Suspense fallback=|| view! { <p>"waiting"</p> }>
                    {move || {
                        let kept = kept.clone();
                        let first_run = Arc::clone(&first_run);
                        Suspend::new(async move {
                            resource.await;
                            if first_run.swap(false, std::sync::atomic::Ordering::SeqCst) {
                                kept.keep();
                                expect_context::<crate::ResponseOptions>()
                                    .set_status(StatusCode::NOT_FOUND);
                            }
                            view! { <p>"resolved"</p> }
                        })
                    }}
                </Suspense>
            }
        }
    };
    let app = ntex::web::test::init_service(
        App::new()
            .with_config(
                ntex::web::WebAppConfig::new().set_value(
                    LeptosOptions::builder()
                        .output_name("response_options_commit")
                        .build(),
                ),
            )
            .route(
                "/",
                crate::render_app_to_stream(page, leptos_router::Method::Get),
            ),
    )
    .await;
    let response = ntex::web::test::call_service(
        &app,
        ntex::web::test::TestRequest::with_uri("/").to_request(),
    )
    .await;
    let status = response.status().as_u16();
    let _ = release.send(());
    let body = ntex::web::test::read_body(response).await;
    assert!(
        String::from_utf8_lossy(&body).contains("resolved"),
        "the fragment of the resource is streamed after the head"
    );
    status
}

/// The static generation of the route `/kept`, whose view keeps its
/// options in `kept`, and sets the status `NOT_FOUND` for
/// [`Entry::InlineStatic`]. For [`Entry::SuspendedStatic`], the view of a
/// `<Suspense>` of the route keeps the options again on its first run, once
/// its resource loaded.
async fn generated(entry: Entry, kept: Kept) {
    use leptos_router::{
        SsrMode,
        components::{Route, Router, Routes},
        path,
        static_routes::StaticRoute,
    };
    let site = crate::tests::support::root::TempRoot::new("response_options_commit_static");
    let not_found = matches!(entry, Entry::InlineStatic);
    let suspends = matches!(entry, Entry::SuspendedStatic);
    let first_run = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let app = {
        let kept = kept.clone();
        move || {
            let kept = kept.clone();
            let first_run = Arc::clone(&first_run);
            view! {
                <Router>
                    <Routes fallback=|| view! { <p>"not found"</p> }>
                        <Route
                            path=path!("/kept")
                            ssr=SsrMode::Static(StaticRoute::new())
                            view=move || {
                                kept.keep();
                                if not_found {
                                    expect_context::<crate::ResponseOptions>()
                                        .set_status(StatusCode::NOT_FOUND);
                                }
                                let suspended = suspends.then(|| {
                                    let resource = Resource::new(|| (), |_| async {});
                                    let kept = kept.clone();
                                    let first_run = Arc::clone(&first_run);
                                    view! {
                                        <Suspense fallback=|| view! { <p>"waiting"</p> }>
                                            {move || {
                                                let kept = kept.clone();
                                                let first_run = Arc::clone(&first_run);
                                                Suspend::new(async move {
                                                    resource.await;
                                                    if first_run.swap(false, std::sync::atomic::Ordering::SeqCst) {
                                                        kept.keep();
                                                    }
                                                    view! { <p>"resolved"</p> }
                                                })
                                            }}
                                        </Suspense>
                                    }
                                });
                                view! { <p>"kept"</p> {suspended} }
                            }
                        />
                    </Routes>
                </Router>
            }
        }
    };
    let (_routes, generator) = crate::generate_route_list_with_ssg(app);
    generator
        .try_generate(
            &LeptosOptions::builder()
                .output_name("response_options_commit_static")
                .site_root(site.to_string_lossy().into_owned())
                .site_pkg_dir("pkg")
                .build(),
        )
        .await
        .expect("static generation");
}

lets_expect! {
    expect(committed_by(entry)) as the_options_that_an_entry_provides {
        let entry = Entry::Page;

        to are_open_while_the_page_renders_and_committed_once_it_is_answered {
            equal(Seen { answer: Some((200, false)), kept: vec![(false, true)] })
        }

        when a_suspense_of_the_page_resolves_after_the_head {
            let entry = Entry::SuspendedPage;
            to are_committed_in_the_fragment_and_its_status_does_not_reach_the_answer {
                equal(Seen { answer: Some((200, false)), kept: vec![(false, true), (true, true)] })
            }
        }

        when it_is_the_shell_of_the_file_fallback {
            let entry = Entry::Shell;
            to are_open_while_the_shell_renders_and_committed_once_it_is_answered {
                equal(Seen { answer: Some((404, false)), kept: vec![(false, true)] })
            }
        }

        when it_is_a_file_that_the_fallback_finds {
            let entry = Entry::FoundFile;
            to are_open_in_the_callback_and_committed_once_the_file_is_answered {
                equal(Seen { answer: Some((200, false)), kept: vec![(false, true)] })
            }

            when the_request_refuses_each_coding_of_the_file {
                let entry = Entry::RefusedFile;
                to are_open_in_the_callback_and_committed_once_the_406_is_answered {
                    equal(Seen { answer: Some((406, true)), kept: vec![(false, true)] })
                }
            }
        }

        when it_is_a_server_function {
            let entry = Entry::ServerFn;
            to are_open_in_the_function_and_committed_once_it_is_answered {
                equal(Seen { answer: Some((200, false)), kept: vec![(false, true)] })
            }

            when the_function_panics {
                let entry = Entry::PanickingServerFn;
                to are_open_in_the_function_and_committed_once_the_panic_is_answered {
                    equal(Seen { answer: Some((500, true)), kept: vec![(false, true)] })
                }
            }

            when it_is_a_websocket_function {
                let entry = Entry::WebSocket;
                to are_open_in_the_function_and_committed_once_the_101_is_answered {
                    equal(Seen { answer: Some((101, true)), kept: vec![(false, true)] })
                }

                when a_handler_of_the_application_runs_its_service {
                    let entry = Entry::WebSocketService;
                    to are_open_in_the_function_and_committed_once_the_101_is_answered {
                        equal(Seen { answer: Some((101, true)), kept: vec![(false, true)] })
                    }
                }
            }
        }

        when it_is_a_static_route_whose_render_is_published {
            let entry = Entry::PublishedStatic;
            to are_open_while_the_view_renders_and_committed_once_the_generation_returns {
                equal(Seen { answer: None, kept: vec![(false, true)] })
            }

            when the_render_sets_an_error_status {
                let entry = Entry::InlineStatic;
                to are_open_while_the_view_renders_and_committed_once_the_generation_returns {
                    equal(Seen { answer: None, kept: vec![(false, true)] })
                }
            }

            when a_suspense_of_its_page_resolves_once_its_resource_is_loaded {
                let entry = Entry::SuspendedStatic;
                to are_open_in_the_fragment_and_committed_once_the_generation_returns {
                    equal(Seen { answer: None, kept: vec![(false, true), (false, true)] })
                }
            }
        }
    }
}

// A handler of the application that runs the service of a WebSocket
// function provides options of its own, so `Entry::WebSocketService` gives
// no options of the adapter and is left out here. `Entry::SuspendedStatic`
// is left out as well: its page reads its options first as the page of
// `Entry::PublishedStatic` does.
lets_expect! {
    expect(first_read_by(entry)) as the_options_that_an_entry_gives_its_application {
        let entry = Entry::Page;

        to are_empty_until_it_writes { equal(vec![Some(parts(None, &[]))]) }

        when a_suspense_of_the_page_resolves_after_the_head {
            let entry = Entry::SuspendedPage;
            to are_empty_in_the_page_and_committed_in_the_fragment {
                equal(vec![Some(parts(None, &[])), None])
            }
        }

        when it_is_the_shell_of_the_file_fallback {
            let entry = Entry::Shell;
            to are_empty_until_it_writes { equal(vec![Some(parts(None, &[]))]) }
        }

        when it_is_a_file_that_the_fallback_finds {
            let entry = Entry::FoundFile;
            to are_empty_until_it_writes { equal(vec![Some(parts(None, &[]))]) }

            when the_request_refuses_each_coding_of_the_file {
                let entry = Entry::RefusedFile;
                to are_empty_until_it_writes { equal(vec![Some(parts(None, &[]))]) }
            }
        }

        when it_is_a_server_function {
            let entry = Entry::ServerFn;
            to are_empty_until_it_writes { equal(vec![Some(parts(None, &[]))]) }

            when the_function_panics {
                let entry = Entry::PanickingServerFn;
                to are_empty_until_it_writes { equal(vec![Some(parts(None, &[]))]) }
            }

            when it_is_a_websocket_function {
                let entry = Entry::WebSocket;
                to are_empty_until_it_writes { equal(vec![Some(parts(None, &[]))]) }
            }
        }

        when it_is_a_static_route_whose_render_is_published {
            let entry = Entry::PublishedStatic;
            to are_empty_until_it_writes { equal(vec![Some(parts(None, &[]))]) }

            when the_render_sets_an_error_status {
                let entry = Entry::InlineStatic;
                to are_empty_until_it_writes { equal(vec![Some(parts(None, &[]))]) }
            }
        }
    }
}
