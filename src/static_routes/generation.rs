//! The generation task behind one static work.

use futures::{
    StreamExt,
    future::{Either, select},
};
use leptos::prelude::expect_context;
use leptos_router::static_routes::RegenerationFn;

use super::work::{Begin, Closed, Rendered, StreamEnd, TaskSeat};
use super::{
    Destination, Permit, RenderCallbacks, RenderedPage, RenderedRoute, StaticOutcome, StaticResult,
    Stored, error_status, read_stored_in, render_stopped, write_static_route_managed,
};
use crate::owner::{InLife, Life};
use crate::response::ResponseOptions;

/// The regeneration streams of a generation, each held in a branch of the
/// life of the render that installed it.
type Subscriptions = futures::stream::SelectAll<InLife<dyn futures::Stream<Item = ()>>>;

/// The generation task behind one static work: it renders while the work
/// wants a render, publishes the render or returns it inline, and installs
/// the regeneration subscriptions of its route as
/// [`Generation::install_regeneration`] decides. The work decides when a
/// render begins and when the work ends.
pub(super) struct Generation {
    // Fields drop in declaration order: the seat ends the work after
    // everything else.
    streams: Subscriptions,
    callbacks: RenderCallbacks,
    /// Where the work publishes its renders, set when the work is
    /// registered.
    destination: Destination,
    regeneration: Regeneration,
    /// The page is on disk, as [`page_on_disk`] learned it.
    page_published: bool,
    seat: TaskSeat,
}

/// What became of the regeneration that the route of a generation declares.
enum Regeneration {
    /// The route declares none.
    NotDeclared,
    /// Not installed yet: these factories are installed by the first render
    /// that [`Generation::install_regeneration`] accepts.
    Pending(Vec<RegenerationFn>),
    /// The streams were installed.
    Active,
    /// The render that was to install the streams provided no route
    /// parameters to call the factories with.
    Unavailable,
}

/// How the generation learns whether the page is on disk after a render.
#[derive(Debug, PartialEq)]
enum OnDisk {
    Known(bool),
    /// Look at the disk, as [`stored`] does.
    Look,
}

impl Generation {
    pub(super) fn new(
        seat: TaskSeat,
        destination: Destination,
        regenerate: Vec<RegenerationFn>,
        callbacks: RenderCallbacks,
    ) -> Self {
        let regeneration = if regenerate.is_empty() {
            Regeneration::NotDeclared
        } else {
            Regeneration::Pending(regenerate)
        };
        Self {
            streams: Subscriptions::new(),
            callbacks,
            destination,
            regeneration,
            page_published: false,
            seat,
        }
    }

    /// Runs until the work ends.
    pub(super) async fn run(mut self) -> Closed {
        match self.drive().await {
            Err(closed) => closed,
            Ok(never) => match never {},
        }
    }

    async fn drive(&mut self) -> Result<std::convert::Infallible, Closed> {
        loop {
            self.wanted().await?;
            let Begin::Render {
                callbacks,
                for_startup,
            } = std::future::poll_fn(|_| self.seat.poll_begin()).await?
            else {
                continue;
            };
            if let Some(callbacks) = callbacks {
                self.callbacks = *callbacks;
            }
            let Some(rendered) = self.render().await? else {
                continue;
            };
            #[cfg(test)]
            crate::checkpoint::suspended(
                crate::checkpoint::AsyncStep::RenderReturned,
                crate::checkpoint::Key::path(&self.destination.site_root),
            )
            .await;
            let rendered = self.publish(rendered, for_startup).await?;
            self.seat.deliver(rendered)?;
        }
    }

    /// Waits until the work wants a render, passing subscription events to
    /// the work. A stream that ends tells the work through its [`StreamEnd`];
    /// a stream whose life stopped ends after it yields the cause.
    async fn wanted(&mut self) -> Result<(), Closed> {
        loop {
            let wanted = std::future::poll_fn(|_| self.seat.poll_wanted());
            return match select(std::pin::pin!(wanted), self.streams.next()).await {
                Either::Left((wanted, _)) => wanted,
                Either::Right((Some(Ok(())), _)) => self.seat.subscription_fired(),
                Either::Right((Some(Err(_stopped)), _)) => continue,
                Either::Right((None, _)) => std::future::poll_fn(|_| self.seat.poll_wanted()).await,
            };
        }
    }

    /// Renders with the callbacks in use; `None` when the render was given up and
    /// destroyed while its slot still belonged to the work.
    async fn render(&mut self) -> Result<Option<RenderedRoute>, Closed> {
        let render = (self.callbacks.render)(self.seat.owner());
        let abandoned = std::future::poll_fn(|_| self.seat.poll_abandoned());
        match select(render, std::pin::pin!(abandoned)).await {
            Either::Left((rendered, _)) => Ok(Some(rendered)),
            Either::Right((abandoned, render)) => {
                abandoned?;
                drop(render);
                self.seat.render_dropped()?;
                Ok(None)
            }
        }
    }

    /// Publishes a successful render, or returns an error render inline,
    /// and installs the regeneration streams as
    /// [`Self::install_regeneration`] decides. `for_startup` holds when a
    /// caller of `try_generate` waits for the render.
    async fn publish(
        &mut self,
        rendered: RenderedRoute,
        for_startup: bool,
    ) -> Result<Rendered, Closed> {
        let (life, result) = match rendered {
            Ok((life, html)) => {
                let render_slot = self.seat.take_render_slot()?;
                let result = Self::write(&self.destination, &life, html, render_slot).await;
                (Some(life), result)
            }
            Err(error) => (None, Err(error)),
        };
        let installing = life.is_some()
            && self.destination.frame.policy().is_some()
            && matches!(self.regeneration, Regeneration::Pending(_));
        let (page_published, page_unread) =
            match page_on_disk(self.page_published, &result, for_startup, installing) {
                OnDisk::Known(on_disk) => (on_disk, None),
                OnDisk::Look => match stored(&self.destination).await {
                    Ok(on_disk) => (on_disk, None),
                    Err(error) => (false, Some(error)),
                },
            };
        self.page_published = page_published;
        let regeneration_unavailable = match life {
            Some(life) => self.install_regeneration(&life, &result, page_published)?,
            None => false,
        };
        Ok(Rendered {
            result,
            page_published,
            page_unread,
            regeneration_unavailable,
        })
    }

    /// Installs the regeneration streams of the route once, at the first
    /// render whose publication, ended as `result`, [`installs`] accepts;
    /// `life` is the life of that render, and `page_published` says whether
    /// the page is on disk after it. True when the streams could not be
    /// installed: the render provided no route parameters, and the stream
    /// units of the work return. The parameters are read in a branch of
    /// `life`, and the streams installed as [`Self::subscribe`] says; when
    /// that read gives the cause of a stop, nothing is installed, and the
    /// streams are left to a later render.
    fn install_regeneration(
        &mut self,
        life: &Life,
        result: &StaticResult,
        page_published: bool,
    ) -> Result<bool, Closed> {
        if !installs(
            self.destination.frame.policy().is_some(),
            result,
            page_published,
        ) {
            return Ok(false);
        }
        let regenerate = match std::mem::replace(&mut self.regeneration, Regeneration::Active) {
            Regeneration::Pending(regenerate) => regenerate,
            settled @ (Regeneration::NotDeclared
            | Regeneration::Active
            | Regeneration::Unavailable) => {
                self.regeneration = settled;
                return Ok(false);
            }
        };
        use leptos::prelude::GetUntracked;
        // `RawParamsMap` of `leptos_router` 0.8.15 is a private alias of this
        // public `ArcMemo` type.
        // Keep this integration lookup aligned with ResolvedStaticPath::build
        // when updating Leptos.
        let params = life.branch().enter(|| {
            leptos::prelude::Owner::current().and_then(|owner| {
                owner.use_context_bidirectional::<leptos::prelude::ArcMemo<leptos_router::params::ParamsMap>>()
            })
        });
        let params = match params {
            Ok(params) => params,
            Err(_stopped) => {
                self.regeneration = Regeneration::Pending(regenerate);
                return Ok(false);
            }
        };
        let Some(params) = params else {
            self.regeneration = Regeneration::Unavailable;
            self.seat.no_streams_installed()?;
            return Ok(true);
        };
        Self::subscribe(
            life,
            &params.get_untracked(),
            &regenerate,
            &self.seat,
            &mut self.streams,
        )?;
        Ok(false)
    }

    /// What becomes of the render of `life`, `html`, with the parts that
    /// the render set, which [`Life::enter`] of `life` commits:
    /// - when [`Life::enter`] gives the cause of a stop, the failure of
    ///   [`render_stopped`] of it, and nothing is written;
    /// - when [`error_status`] of the parts is `Some`,
    ///   [`StaticOutcome::Inline`] with the page of `html`, that status and
    ///   the parts, and nothing is written;
    /// - otherwise [`StaticOutcome::Published`] when
    ///   [`write_static_route_managed`] succeeds, and its failure when it
    ///   fails.
    async fn write(
        destination: &Destination,
        life: &Life,
        html: String,
        render_permit: Option<Permit>,
    ) -> StaticResult {
        let parts = life
            .enter(|| expect_context::<ResponseOptions>().commit())
            .map_err(|cause| render_stopped(destination.artifact.route(), cause))?;
        if let Some(status) = error_status(&parts) {
            return Ok(StaticOutcome::Inline(RenderedPage::new(
                html, status, parts,
            )));
        }
        write_static_route_managed(destination, parts, html, render_permit)
            .await
            .map(|()| StaticOutcome::Published)
    }

    /// Installs the regeneration streams of the render of `life`, each with
    /// the marker that ends its share of the work. The factories are called,
    /// in their order, and their streams polled under the root Owner of the
    /// render, so a factory reads the contexts of the render and those that
    /// the factories called before it provide. Each factory is called, and
    /// its stream held, in a branch of `life` of its own, which is stopped as
    /// the documentation of [`Life`] says for a branch. Each branch holds a
    /// handle of `life`; [`Life`] says when the render ends.
    fn subscribe(
        life: &Life,
        params: &leptos_router::params::ParamsMap,
        regenerate: &[RegenerationFn],
        seat: &TaskSeat,
        streams: &mut Subscriptions,
    ) -> Result<(), Closed> {
        let ends = seat.streams_installed()?;
        streams.extend(regenerate.iter().zip(ends).filter_map(|(regenerate, end)| {
            let life = life.branch();
            let stream = life.enter(|| regenerate(params)).ok()?;
            let stream = Ending { stream, _end: end };
            Some(
                life.work_pinned(
                    Box::pin(stream) as std::pin::Pin<Box<dyn futures::Stream<Item = ()>>>
                ),
            )
        }));
        Ok(())
    }
}

/// Whether a render with a reactive scope, whose publication ended as `result`,
/// installs the regeneration of its route, when `bounded` by a policy and with
/// the page on disk after it (`page_published`) or not. Without a policy it
/// does. Under a policy it does when the page is published or rendered inline,
/// or when a failed publication leaves a page on disk, which a cache hit
/// serves, so that a later event can publish it; a failed publication of a page
/// that is not on disk installs nothing.
fn installs(bounded: bool, result: &StaticResult, page_published: bool) -> bool {
    !bounded || result.is_ok() || page_published
}

/// How the generation learns whether the page is on disk after a render
/// that ended as `result`, when `published_before` says what it knew
/// before. A published page is on disk, and an inline or failed render
/// leaves a page that was on disk in place. Otherwise the generation looks
/// when an earlier process may have published the page, that is when a
/// caller of `try_generate` waits for the render (`for_startup`), and when a
/// failed publication decides whether the regeneration is installed under a
/// policy (`installing`), since [`installs`] needs the answer. In the other
/// cases the page is taken as not on disk: the generation began for a cache
/// miss of a page that was not on disk, or learned the answer at its first
/// render.
fn page_on_disk(
    published_before: bool,
    result: &StaticResult,
    for_startup: bool,
    installing: bool,
) -> OnDisk {
    match result {
        Ok(StaticOutcome::Published) => OnDisk::Known(true),
        _ if published_before => OnDisk::Known(true),
        Ok(StaticOutcome::Inline { .. }) | Err(_) if for_startup => OnDisk::Look,
        Err(_) if installing => OnDisk::Look,
        Ok(StaticOutcome::Inline { .. }) | Err(_) => OnDisk::Known(false),
    }
}

/// Whether the page of `destination` is on disk, read in the site root of
/// its frame as a cache hit reads it ([`read_stored_in`]), or why the read could not tell: the render reports
/// that as [`Rendered::page_unread`] and takes the page as not on disk.
async fn stored(destination: &Destination) -> Result<bool, String> {
    let file = destination.artifact.file().clone();
    match read_stored_in(destination.frame.root().clone(), file).await {
        Stored::Page(..) => Ok(true),
        Stored::Absent | Stored::Unstorable => Ok(false),
        Stored::Damaged(error) | Stored::Failed(error) => Err(error.to_string()),
    }
}

/// A regeneration stream with its share of the work. Fields drop in
/// declaration order: the stream's unit returns after the stream is dropped.
struct Ending<S> {
    stream: S,
    _end: StreamEnd,
}

impl<S: futures::Stream<Item = ()> + Unpin> futures::Stream for Ending<S> {
    type Item = ();
    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<()>> {
        std::pin::Pin::new(&mut self.stream).poll_next(cx)
    }
}

#[cfg(test)]
#[path = "generation_specs.rs"]
mod specs;
