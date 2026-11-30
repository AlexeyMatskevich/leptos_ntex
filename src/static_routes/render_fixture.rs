//! The case through which specifications of static work call
//! `StaticRuntime::render`, and the render that stops until the
//! specification releases it.

use super::{Demand, StaticResult, StaticRuntime};
use crate::environment::AppContext;
use crate::path::ArtifactPath;
use crate::tests::support::runtime::within;
use futures::{
    FutureExt,
    channel::oneshot,
    future::{Either, Shared},
};
use leptos::{IntoView, config::LeptosOptions};
use leptos_router::static_routes::RegenerationFn;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// The options of a caller whose site root is `site_root`, spelled as given.
fn options(site_root: &Path) -> LeptosOptions {
    LeptosOptions::builder()
        .output_name("static_render")
        .site_root(site_root.to_string_lossy().into_owned())
        .build()
}

/// A cache miss of a page, as a specification renders it.
pub(super) struct RenderCase<A, C> {
    site_root: PathBuf,
    page: ArtifactPath,
    app: A,
    context: C,
    regenerate: Vec<RegenerationFn>,
}

/// A cache miss of `page` under `site_root`, spelled as given, that renders
/// `app` with an empty context and without regeneration streams.
pub(super) fn render_case<A>(site_root: &Path, page: &str, app: A) -> RenderCase<A, fn()> {
    RenderCase {
        site_root: site_root.to_path_buf(),
        page: page.into(),
        app,
        context: || {},
        regenerate: Vec::new(),
    }
}

impl<A, C> RenderCase<A, C> {
    /// The case with `context` as the additional context of the render.
    pub(super) fn context<D>(self, context: D) -> RenderCase<A, D> {
        RenderCase {
            site_root: self.site_root,
            page: self.page,
            app: self.app,
            context,
            regenerate: self.regenerate,
        }
    }

    /// The case with `regenerate` as the regeneration streams of the page.
    pub(super) fn regenerate(self, regenerate: Vec<RegenerationFn>) -> Self {
        Self { regenerate, ..self }
    }

    /// The one call of `StaticRuntime::render` that a specification makes.
    pub(super) async fn on<IV>(self, runtime: &Arc<StaticRuntime>) -> StaticResult
    where
        A: Fn() -> IV + Clone + Send + 'static,
        IV: IntoView + 'static,
        C: Fn() + Clone + Send + 'static,
    {
        runtime
            .render(
                Demand::Request,
                options(&self.site_root),
                self.page,
                self.app,
                AppContext::new(self.context),
                self.regenerate,
            )
            .await
    }
}

/// The place that a caller of a case under `site_root` passes once it
/// started or joined the work of its page.
pub(super) fn admission(site_root: &Path) -> crate::checkpoint::Key {
    crate::checkpoint::Key::path(Path::new(&*options(site_root).site_root))
}

/// The wait of one render: tells `started` when first polled, then waits
/// until the release is sent or dropped.
pub(super) struct Wait {
    started: Option<oneshot::Sender<()>>,
    released: Shared<oneshot::Receiver<()>>,
}

impl Wait {
    pub(super) async fn pass(self) {
        if let Some(started) = self.started {
            let _ = started.send(());
        }
        let _ = self.released.await;
    }
}

/// The side of the application: where a render of a specification stops.
#[derive(Clone, Default)]
pub(super) struct RenderStop(Arc<Mutex<Option<Wait>>>);

/// The side of the specification of an armed [`RenderStop`].
pub(super) struct StoppedRender {
    /// Told when the render that stops is first polled.
    pub(super) started: oneshot::Receiver<()>,
    /// Releases the render when sent or dropped.
    pub(super) release: oneshot::Sender<()>,
}

impl RenderStop {
    /// Arms the stop, replacing an earlier arming: the next render stops.
    pub(super) fn arm(&self) -> StoppedRender {
        let (started, started_rx) = oneshot::channel();
        let (release, released) = oneshot::channel();
        *self.0.lock().unwrap() = Some(Wait {
            started: Some(started),
            released: released.shared(),
        });
        StoppedRender {
            started: started_rx,
            release,
        }
    }

    /// Called while a view is built: the wait of the render that the stop
    /// holds; `None` when the stop is not armed or another render took it.
    pub(super) fn take(&self) -> Option<Wait> {
        self.0.lock().unwrap().take()
    }

    /// [`RenderStop::take`] and its wait: a render without a wait passes at
    /// once.
    pub(super) fn first(&self) -> impl Future<Output = ()> + Send + 'static + use<> {
        let wait = self.take();
        async move {
            if let Some(wait) = wait {
                wait.pass().await;
            }
        }
    }

    /// As [`RenderStop::take`], but the stop stays armed: every render until
    /// the release waits, and the first tells `started`.
    pub(super) fn each(&self) -> Option<Wait> {
        self.0.lock().unwrap().as_mut().map(|armed| Wait {
            started: armed.started.take(),
            released: armed.released.clone(),
        })
    }
}

/// An armed stop and its specification side.
pub(super) fn stopped_render() -> (RenderStop, StoppedRender) {
    let stop = RenderStop::default();
    let stopped = stop.arm();
    (stop, stopped)
}

/// Polls `caller` until the render it started stops, as the named step
/// `step`; fails the specification when the caller is answered first or the
/// stop is dropped before the render started.
pub(super) async fn until_stopped<F: Future + Unpin>(
    step: &'static str,
    caller: &mut F,
    started: oneshot::Receiver<()>,
) {
    match within(step, futures::future::select(caller, started)).await {
        Either::Right((Ok(()), _)) => {}
        Either::Right((Err(oneshot::Canceled), _)) => {
            panic!("{step}: the stop was dropped before the render started")
        }
        Either::Left(_) => panic!("{step}: the caller was answered before its render stopped"),
    }
}
