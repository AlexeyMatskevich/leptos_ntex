//! Generation scope must outlive every stream created before a factory fails.
//!
//! Each run takes a thread of its own, [`observe`]; a run that ends with a
//! panic is observed as the text of that panic.
use futures::{Stream, channel::oneshot};
use leptos::prelude::*;
use leptos_ntex_unofficial::{
    LeptosRoutes, RequestRuntime, generate_route_list_with_exclusions_and_ssg_and_context,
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
#[derive(Default)]
struct Events {
    drops: Mutex<Vec<Option<usize>>>,
    cleanups: AtomicUsize,
    unwound: AtomicUsize,
    done: Mutex<Option<oneshot::Sender<()>>>,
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
}
impl Stream for Subscription {
    type Item = ();
    fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<()>> {
        Poll::Ready(None)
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
fn factory(events: Arc<Events>, outcome: FactoryOutcome, first: bool) -> Subscription {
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
    }
}
fn shell(events: Arc<Events>, outcome: FactoryOutcome) -> impl IntoView {
    let parent = events.clone();
    view! { <Router><Routes fallback=|| "missing">
        <ParentRoute path=path!("/parent") view=Outlet
            ssr=SsrMode::Static(StaticRoute::new().regenerate(move |_| factory(parent.clone(),outcome,true)))>
            <Route path=path!("/child") view=|| "nested static page"
                ssr=SsrMode::Static(StaticRoute::new().regenerate(move |_| factory(events.clone(),outcome,false)))/>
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
    /// `try_generate` returned the count of completed paths, or the paths of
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
/// a run that made no progress within its wait, or a render that ended
/// without its cleanup.
fn observe(startup: bool, outcome: FactoryOutcome) -> Result<Observed, String> {
    std::thread::spawn(move || run(startup, outcome))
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

/// The run of [`observe`], on the thread that calls it.
fn run(startup: bool, outcome: FactoryOutcome) -> Result<Observed, String> {
    let root = Root::new();
    let events = Arc::new(Events::default());
    let observed = events.clone();
    let (done, complete) = oneshot::channel();
    *events.done.lock().unwrap() = Some(done);
    let options = LeptosOptions::builder()
        .output_name("factory_lifetime")
        .site_root(root.0.to_string_lossy().into_owned())
        .build();
    let installed = ntex::rt::System::build()
        .testing()
        .build(RequestRuntime::new(ntex::rt::DefaultRuntime))
        .block_on(async move {
            ntex::time::timeout(ntex::time::Millis(5000), async move {
                let app_fn = move || shell(events.clone(), outcome);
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
                    let app =
                        test::init_service(App::new().state(options).leptos_routes(routes, app_fn))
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
                complete
                    .await
                    .map(|()| installed)
                    .map_err(|_| "the render ended without its cleanup".to_owned())
            })
            .await
            .unwrap_or_else(|_| Err("the run made no progress within 5 s".to_owned()))
        })?;
    let drops = observed.drops.lock().unwrap().clone();
    Ok((
        drops,
        observed.cleanups.load(Ordering::SeqCst),
        observed.unwound.load(Ordering::SeqCst),
        installed,
    ))
}
lets_expect! {
    expect(observe(startup,outcome)) as regeneration_factory_lifetime {
        let startup=true; let outcome=FactoryOutcome::Returns;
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
        }
    }
}
