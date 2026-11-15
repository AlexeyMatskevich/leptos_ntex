//! The reactive Owner of the render of a static page with two regeneration
//! functions, and the streams that those functions return. When the streams
//! end at their first poll, each stream that a function returned is dropped
//! before that Owner is cleaned up, also when the other function panics.
//! When they wait until a `RequestScope` that owns the generation closes,
//! which the root future of a System opened and drops, that close cleans up
//! the Owner, and then drops them.
//!
//! Each run takes a thread of its own, [`observe`]; a run that ends with a
//! panic is observed as the text of that panic.
use futures::{Stream, channel::oneshot};
use leptos::prelude::*;
use leptos_ntex_unofficial::{
    LeptosRoutes, RequestRuntime, RequestScope,
    generate_route_list_with_exclusions_and_ssg_and_context,
};
use leptos_router::{
    SsrMode,
    components::{Outlet, ParentRoute, Route, Router, Routes},
    path,
    static_routes::StaticRoute,
};
use lets_expect::*;
use ntex::web::{App, test};
use std::{
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll},
};

#[derive(Clone, Copy, PartialEq)]
enum FactoryOutcome {
    Returns,
    FirstPanics,
    LaterPanics,
    BothPanic,
}
/// How the stream of a regeneration function goes once it is polled.
#[derive(Clone, Copy, PartialEq)]
enum StreamEnding {
    /// It ends at its first poll.
    EndsAtItsFirstPoll,
    /// It waits until it is dropped, and announces its first poll. The run
    /// goes on a System without `RequestRuntime`, whose root future opens a
    /// `RequestScope` first, which owns the generation, and drops it once
    /// each stream was polled.
    Waits,
}
#[derive(Default)]
struct Events {
    drops: Mutex<Vec<Option<usize>>>,
    cleanups: AtomicUsize,
    unwound: AtomicUsize,
    done: Mutex<Option<oneshot::Sender<()>>>,
    /// Where a stream of [`StreamEnding::Waits`] announces its first poll.
    polled: Mutex<Option<futures::channel::mpsc::UnboundedSender<()>>>,
}
struct PanicWitness(Arc<Events>);
impl Drop for PanicWitness {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.unwound.fetch_add(1, Ordering::SeqCst);
        }
    }
}
struct Subscription {
    value: StoredValue<usize>,
    events: Arc<Events>,
    ending: StreamEnding,
    announced: bool,
}
impl Stream for Subscription {
    type Item = ();
    fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<()>> {
        let this = self.get_mut();
        match this.ending {
            StreamEnding::EndsAtItsFirstPoll => Poll::Ready(None),
            StreamEnding::Waits => {
                if !std::mem::replace(&mut this.announced, true)
                    && let Some(polled) = this.events.polled.lock().unwrap().as_ref()
                {
                    let _ = polled.unbounded_send(());
                }
                Poll::Pending
            }
        }
    }
}
impl Drop for Subscription {
    fn drop(&mut self) {
        self.events
            .drops
            .lock()
            .unwrap()
            .push(self.value.try_get_value());
    }
}
fn factory(
    events: Arc<Events>,
    outcome: FactoryOutcome,
    ending: StreamEnding,
    first: bool,
) -> Subscription {
    if first {
        let events = events.clone();
        on_cleanup(move || {
            events.cleanups.fetch_add(1, Ordering::SeqCst);
            if let Some(done) = events.done.lock().unwrap().take() {
                let _ = done.send(());
            }
        });
    }
    let panics = match outcome {
        FactoryOutcome::Returns => false,
        FactoryOutcome::FirstPanics => first,
        FactoryOutcome::LaterPanics => !first,
        FactoryOutcome::BothPanic => true,
    };
    if panics {
        let _witness = PanicWitness(events);
        // Without the panic hook, so that the run prints nothing for it.
        std::panic::resume_unwind(Box::new("controlled regeneration factory panic"));
    }
    Subscription {
        value: StoredValue::new(7),
        events,
        ending,
        announced: false,
    }
}
fn shell(events: Arc<Events>, outcome: FactoryOutcome, ending: StreamEnding) -> impl IntoView {
    let parent = events.clone();
    view! { <Router><Routes fallback=|| "missing">
        <ParentRoute path=path!("/parent") view=Outlet
            ssr=SsrMode::Static(StaticRoute::new().regenerate(move |_| factory(parent.clone(),outcome,ending,true)))>
            <Route path=path!("/child") view=|| "nested static page"
                ssr=SsrMode::Static(StaticRoute::new().regenerate(move |_| factory(events.clone(),outcome,ending,false)))/>
        </ParentRoute>
    </Routes></Router> }
}
struct Root(PathBuf);
impl Root {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "static_factory_scope_{}_{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
/// What the render that installed the regeneration ended with for the
/// caller that waited for it.
#[derive(Debug, PartialEq)]
enum Installed {
    /// `try_generate` returned the count of completed pages, or the paths of
    /// its failures.
    Generated(Result<usize, Vec<String>>),
    /// The cache miss was answered with this status.
    Answered(u16),
}

/// What a run observed: the values that the streams held when they were
/// dropped, the cleanups of the render, the factories that unwound, and
/// what the render that installed the regeneration ended with.
type Observed = (Vec<Option<usize>>, usize, usize, Installed);

/// What a run of the regeneration of the page observed, as the run goes on
/// a thread of its own, or the text of what ended the run instead: a panic,
/// a run that made no progress within its wait, a render that ended without
/// its cleanup, or, with [`StreamEnding::Waits`], a render that was cleaned
/// up before the scope that owns the generation closed.
fn observe(
    startup: bool,
    outcome: FactoryOutcome,
    ending: StreamEnding,
) -> Result<Observed, String> {
    std::thread::spawn(move || run(startup, outcome, ending))
        .join()
        .unwrap_or_else(|payload| {
            Err(payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| {
                    payload
                        .downcast_ref::<&str>()
                        .map(|text| (*text).to_owned())
                })
                .unwrap_or_else(|| "a payload that is not text".to_owned()))
        })
}

/// The run of [`observe`], on the thread that calls it. With
/// [`StreamEnding::EndsAtItsFirstPoll`], the System runs under
/// `RequestRuntime`, its root future returns once the render was cleaned
/// up, and the drops and cleanups are read after the System returned; with
/// [`StreamEnding::Waits`], the root future drops the scope that it opened
/// once each stream that a function returned was polled, so that the scope
/// closes while the streams wait, and reads them right after that drop,
/// while the runtime still runs.
fn run(startup: bool, outcome: FactoryOutcome, ending: StreamEnding) -> Result<Observed, String> {
    let root = Root::new();
    let events = Arc::new(Events::default());
    let observed = events.clone();
    let (done, complete) = oneshot::channel();
    *events.done.lock().unwrap() = Some(done);
    let (polled, mut first_polls) = futures::channel::mpsc::unbounded();
    *events.polled.lock().unwrap() = Some(polled);
    let streams = match outcome {
        FactoryOutcome::Returns => 2,
        FactoryOutcome::FirstPanics | FactoryOutcome::LaterPanics => 1,
        FactoryOutcome::BothPanic => 0,
    };
    let options = LeptosOptions::builder()
        .output_name("factory_lifetime")
        .site_root(root.0.to_string_lossy().into_owned())
        .build();
    let system = ntex::rt::System::build().testing();
    let system = match ending {
        StreamEnding::EndsAtItsFirstPoll => {
            system.build(RequestRuntime::new(ntex::rt::DefaultRuntime))
        }
        StreamEnding::Waits => system.build(ntex::rt::DefaultRuntime),
    };
    let installed = system.block_on(async move {
        let scope = (ending == StreamEnding::Waits).then(RequestScope::new);
        ntex::time::timeout(ntex::time::Millis(5000), async move {
            let cleanups = events.clone();
            let app_fn = move || shell(events.clone(), outcome, ending);
            let (routes, generator) = generate_route_list_with_exclusions_and_ssg_and_context(
                app_fn.clone(),
                None,
                || {},
            );
            let installed = if startup {
                Installed::Generated(match generator.try_generate(&options).await {
                    Ok(report) => Ok(report.completed),
                    Err(error) => Err(error
                        .failures()
                        .iter()
                        .map(|(path, _)| path.clone())
                        .collect()),
                })
            } else {
                drop(generator);
                let app = test::init_service(
                    App::new()
                        .with_config(ntex::web::WebAppConfig::new().set_value(options))
                        .leptos_routes(routes, app_fn),
                )
                .await;
                let response = test::call_service(
                    &app,
                    test::TestRequest::with_uri("/parent/child").to_request(),
                )
                .await;
                let status = response.status().as_u16();
                let _ = test::read_body(response).await;
                Installed::Answered(status)
            };
            match ending {
                StreamEnding::EndsAtItsFirstPoll => complete
                    .await
                    .map(|()| (installed, None))
                    .map_err(|_| "the render ended without its cleanup".to_owned()),
                StreamEnding::Waits => {
                    for _ in 0..streams {
                        futures::StreamExt::next(&mut first_polls).await;
                    }
                    match cleanups.cleanups.load(Ordering::SeqCst) {
                        0 => {
                            drop(scope);
                            let at_the_close = (
                                cleanups.drops.lock().unwrap().clone(),
                                cleanups.cleanups.load(Ordering::SeqCst),
                            );
                            Ok((installed, Some(at_the_close)))
                        }
                        _ => Err("the render was cleaned up before its scope closed".to_owned()),
                    }
                }
            }
        })
        .await
        .unwrap_or_else(|_| Err("the run made no progress within 5 s".to_owned()))
    })?;
    let (installed, at_the_close) = installed;
    let (drops, cleanups) = at_the_close.unwrap_or_else(|| {
        (
            observed.drops.lock().unwrap().clone(),
            observed.cleanups.load(Ordering::SeqCst),
        )
    });
    Ok((
        drops,
        cleanups,
        observed.unwound.load(Ordering::SeqCst),
        installed,
    ))
}
lets_expect! {
    expect(observe(startup,outcome,ending)) as regeneration_factory_lifetime {
        let startup=true; let outcome=FactoryOutcome::Returns;
        let ending=StreamEnding::EndsAtItsFirstPoll;
        let installed=Installed::Generated(Ok(1));
        to drops_both_streams_before_cleanup_and_generates_the_page { equal(Ok((vec![Some(7),Some(7)],1,0,installed))) }
        when first_factory_panics { let outcome=FactoryOutcome::FirstPanics;
            to drops_the_stream_of_the_other_factory_before_cleanup_and_generates_the_page { equal(Ok((vec![Some(7)],1,1,installed))) }
        }
        when later_factory_panics { let outcome=FactoryOutcome::LaterPanics;
            to preserves_the_created_stream_until_its_drop_and_generates_the_page { equal(Ok((vec![Some(7)],1,1,installed))) }
        }
        when both_factories_panic { let outcome=FactoryOutcome::BothPanic;
            to drops_no_stream_before_cleanup_and_generates_the_page { equal(Ok((vec![],1,2,installed))) }
        }
        when the_streams_wait_until_the_scope_that_owns_the_generation_closes { let ending=StreamEnding::Waits;
            to drops_both_streams_after_the_cleanup_at_that_close_and_generates_the_page { equal(Ok((vec![None,None],1,0,installed))) }
            when first_factory_panics { let outcome=FactoryOutcome::FirstPanics;
                to drops_the_stream_of_the_other_factory_after_the_cleanup_at_that_close_and_generates_the_page { equal(Ok((vec![None],1,1,installed))) }
            }
            when later_factory_panics { let outcome=FactoryOutcome::LaterPanics;
                to drops_the_created_stream_after_the_cleanup_at_that_close_and_generates_the_page { equal(Ok((vec![None],1,1,installed))) }
            }
        }
        when generation_is_on_demand {
            let startup=false;
            let installed=Installed::Answered(200);
            to drops_both_streams_before_cleanup_and_answers_the_cache_miss_with_200 { equal(Ok((vec![Some(7),Some(7)],1,0,installed))) }
            when first_factory_panics { let outcome=FactoryOutcome::FirstPanics;
                to drops_the_stream_of_the_other_factory_before_cleanup_and_answers_the_cache_miss_with_200 { equal(Ok((vec![Some(7)],1,1,installed))) }
            }
            when later_factory_panics { let outcome=FactoryOutcome::LaterPanics;
                to preserves_the_created_stream_until_its_drop_and_answers_the_cache_miss_with_200 { equal(Ok((vec![Some(7)],1,1,installed))) }
            }
            when both_factories_panic { let outcome=FactoryOutcome::BothPanic;
                to drops_no_stream_before_cleanup_and_answers_the_cache_miss_with_200 { equal(Ok((vec![],1,2,installed))) }
            }
            when the_streams_wait_until_the_scope_that_owns_the_generation_closes { let ending=StreamEnding::Waits;
                to drops_both_streams_after_the_cleanup_at_that_close_and_answers_the_cache_miss_with_200 { equal(Ok((vec![None,None],1,0,installed))) }
                when first_factory_panics { let outcome=FactoryOutcome::FirstPanics;
                    to drops_the_stream_of_the_other_factory_after_the_cleanup_at_that_close_and_answers_the_cache_miss_with_200 { equal(Ok((vec![None],1,1,installed))) }
                }
                when later_factory_panics { let outcome=FactoryOutcome::LaterPanics;
                    to drops_the_created_stream_after_the_cleanup_at_that_close_and_answers_the_cache_miss_with_200 { equal(Ok((vec![None],1,1,installed))) }
                }
            }
        }
    }
}
