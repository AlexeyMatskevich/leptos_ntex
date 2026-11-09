//! Route-list generation and executor initialization.
//!
//! Hosts the [`NtexRouteListing`] type used by
//! [`LeptosRoutes`](crate::LeptosRoutes) /
//! [`register_leptos_routes`](crate::register_leptos_routes), the
//! `generate_route_list*` family, and [`try_init_executor`].

use leptos::IntoView;
use leptos_router::{
    ExpandOptionals, Method, PathSegment, RouteList, RouteListing, SsrMode,
    static_routes::RegenerationFn,
};
use std::sync::Arc;

use crate::environment::{AppContext, Environment};
use crate::static_routes::StaticRouteGenerator;

pub(crate) mod walk_gate;

/// A route that this application can serve.
///
/// Produced by [`generate_route_list`] and consumed by
/// [`LeptosRoutes::leptos_routes`](crate::LeptosRoutes::leptos_routes) or
/// [`register_leptos_routes`](crate::register_leptos_routes).
#[derive(Clone, Debug)]
pub struct NtexRouteListing {
    pub(crate) path: String,
    pub(crate) mode: SsrMode,
    pub(crate) methods: Vec<Method>,
    pub(crate) regenerate: Vec<RegenerationFn>,
    pub(crate) exclude: bool,
    pub(crate) runtime: Arc<crate::static_routes::StaticRuntime>,
}

trait NtexPath {
    fn to_ntex_path(&self) -> String;
}

/// The ntex paths of the route whose path is `segments`, one for each
/// expansion of its optional parameters, as the listings of the route name
/// them.
pub(crate) fn listing_paths(segments: Vec<PathSegment>) -> Vec<String> {
    segments
        .expand_optionals()
        .into_iter()
        .map(|path| {
            let path = path.to_ntex_path();
            if path.is_empty() {
                "/".to_string()
            } else {
                path
            }
        })
        .collect()
}

impl NtexPath for Vec<PathSegment> {
    fn to_ntex_path(&self) -> String {
        let mut path = String::new();
        for segment in self {
            match segment {
                PathSegment::Static(s) => {
                    // A multi-segment path arrives as separate `Static`
                    // segments WITHOUT leading slashes (`/outer/inner` splits),
                    // while a lone `/about` is stored whole — so insert a
                    // separator only when the text does not already carry one.
                    if !s.is_empty() && !s.starts_with('/') {
                        path.push('/');
                    }
                    path.push_str(s);
                }
                PathSegment::Param(s) => {
                    // A param is always its own segment, so its separator does
                    // NOT depend on the (always-non-empty in practice) name —
                    // gating the `/` on `!name.is_empty()` while still emitting
                    // the braces would glue a degenerate `Param("")` onto the
                    // previous segment as `…{}` with no separator.
                    path.push('/');
                    path.push('{');
                    path.push_str(s);
                    path.push('}');
                }
                PathSegment::Splat(s) => {
                    // ntex tail-segment syntax: `{name}*` matches the whole
                    // remainder of the path. The actix-style `{name:.*}` is a
                    // custom regex on a SINGLE segment in ntex-router, so it
                    // silently stops matching at the next `/` (nested URLs
                    // would fall through to the catch-all/fallback). Leptos
                    // splats are always terminal, which is exactly what the
                    // ntex tail match requires. The leading `/` is emitted
                    // unconditionally for the same reason as `Param`.
                    path.push('/');
                    path.push('{');
                    path.push_str(s);
                    path.push_str("}*");
                }
                PathSegment::Unit => {}
                PathSegment::OptionalParam(s) => {
                    // `expand_optionals()` runs before this, so an
                    // `OptionalParam` reaching here is a contract violation
                    // (a future caller, a bypassed expansion, an upstream
                    // regression). Log it, but degrade to a matchable
                    // `Param`-shaped segment rather than silently dropping the
                    // segment — dropping it produced a *wrong but live* route
                    // (e.g. `/users/{id}` collapsing to `/users/`).
                    crate::diag::report(crate::diag::Level::Error, || {
                        "to_ntex_path should only be called on expanded paths, \
                         which do not have OptionalParam any longer; \
                         falling back to a required param segment"
                            .to_owned()
                    });
                    path.push('/');
                    path.push('{');
                    path.push_str(s);
                    path.push('}');
                }
            }
        }
        path
    }
}

/// A listing of a route walk before it takes the runtime of its call in
/// [`NtexRouteListing::of`].
struct Listed {
    path: String,
    mode: SsrMode,
    methods: Vec<Method>,
    regenerate: Vec<RegenerationFn>,
    exclude: bool,
}

trait IntoRouteListing {
    fn into_route_listing(self) -> Vec<Listed>;
}

impl IntoRouteListing for RouteListing {
    fn into_route_listing(self) -> Vec<Listed> {
        listing_paths(self.path().to_vec())
            .into_iter()
            .map(|path| Listed {
                path,
                mode: self.mode().clone(),
                methods: self.methods().collect(),
                regenerate: self.regenerate().into(),
                exclude: false,
            })
            .collect()
    }
}

impl Default for NtexRouteListing {
    fn default() -> Self {
        Self::new(String::new(), SsrMode::default(), [], Vec::new())
    }
}

impl NtexRouteListing {
    /// Creates a route listing from its parts.
    pub fn new(
        path: String,
        mode: SsrMode,
        methods: impl IntoIterator<Item = Method>,
        regenerate: impl Into<Vec<RegenerationFn>>,
    ) -> Self {
        Self::of(
            Listed {
                path,
                mode,
                methods: methods.into_iter().collect(),
                regenerate: regenerate.into(),
                exclude: false,
            },
            crate::static_routes::StaticRuntime::shared(),
        )
    }

    /// The listing `listed` with the runtime `runtime`.
    fn of(listed: Listed, runtime: Arc<crate::static_routes::StaticRuntime>) -> Self {
        let Listed {
            path,
            mode,
            methods,
            regenerate,
            exclude,
        } = listed;
        Self {
            path,
            mode,
            methods,
            regenerate,
            exclude,
            runtime,
        }
    }

    /// The path this route handles.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The SSR rendering mode for this route.
    pub fn mode(&self) -> SsrMode {
        self.mode.clone()
    }

    /// The HTTP methods this route accepts.
    pub fn methods(&self) -> impl Iterator<Item = Method> + '_ {
        self.methods.iter().copied()
    }
}

/// Walks the Leptos router tree and returns a list of routes that can be
/// registered with ntex using [`LeptosRoutes::leptos_routes`](crate::LeptosRoutes::leptos_routes)
/// or [`register_leptos_routes`](crate::register_leptos_routes).
///
/// The app is walked in a reactive scope of its own: a new root reactive
/// Owner with a shared context for server rendering, and the Owners nested in
/// it, on the calling thread. The tasks of the walk are the tasks spawned
/// through [`NtexExecutor`](crate::NtexExecutor) or the `Server::spawn` of
/// [`NtexServerFnBackend`](crate::NtexServerFnBackend):
///
/// - in that scope before the walk ends, such as the task of a `Resource`
///   created outside the routes: the walk keeps such a task and destroys it
///   as the walk ends;
/// - on the calling thread while the walk ends, such as by an `on_cleanup`
///   hook or by the destructor of a task that the walk keeps: such a task is
///   destroyed at once, before the call that spawns it returns, and
///   `Server::spawn` returns an error for it.
///
/// The walk hands none of them to the ntex runtime, so it needs no running
/// ntex runtime for them. The steps below run before this function returns,
/// and the walk ends in the first two of them:
///
/// - the tasks that the walk keeps are destroyed;
/// - the adapter cleans up the root Owner of the walk once, with no Owner
///   current: an `on_cleanup` hook that runs then runs without a current
///   Owner, and a panic in that cleanup is reported once and does not leave
///   this function;
/// - the Owner that was current where this function was called is current
///   again.
///
/// When the app panics during the walk, the panic continues from this
/// function with its payload after the steps above, without a report of the
/// adapter, and `RouteList::is_generating` returns `false` on this thread
/// afterwards.
///
/// With `leptos_router` 0.8.15 and `leptos_server` 0.8.7, a walk
/// suppresses the loading of resources through one flag of the process,
/// which the end of any walk clears. The walks of the `generate_route_list*`
/// functions on different threads run one at a time, so the end of one of
/// them does not end the suppression for the other.
///
/// A walk of these functions does not overlap the following calls, polls and
/// destructions of application code that the adapter makes on another thread,
/// where that code starts no walk of these functions:
///
/// - the calls and polls of the code of a page of a route of
///   [`LeptosRoutes::leptos_routes`](crate::LeptosRoutes::leptos_routes)
///   rendered as `OutOfOrder`, `PartiallyBlocked`, `InOrder` or `Async`, and
///   the `on_cleanup` hooks that run as the adapter cleans up the root Owner
///   of such a page;
/// - the polls and the destruction, also before its first poll, of the future
///   of [`StaticRouteGenerator::try_generate`](crate::StaticRouteGenerator::try_generate),
///   which destroy the values of the application that the generator holds;
/// - the destruction of the values of the application that the handler of a
///   route holds, as ntex drops the service of the route, for a route that a
///   `render_app_*` function, `file_and_error_handler`,
///   `file_and_error_handler_with_context` or
///   `handle_server_fns_with_context` returns, or that
///   `LeptosRoutes::leptos_routes` registers for the listing of a static
///   route;
/// - the destruction, as `LeptosRoutes::leptos_routes` returns, on an `App`
///   or through [`register_leptos_routes`](crate::register_leptos_routes), of
///   the app that it takes with no listing and of a listing that it takes
///   excluded;
/// - the destruction of the function of a
///   [`PanicResponse`](crate::PanicResponse) registered with `App::state`, as
///   ntex drops the service of the application;
/// - the destruction of the middleware of the function of a service that
///   [`get_server_fn_service`](crate::get_server_fn_service) returned, as the
///   service is dropped after a run of it;
/// - the destruction of the payload of a panic of a task spawned through
///   `leptos::task::spawn_local` that [`NtexExecutor`](crate::NtexExecutor)
///   runs.
///
/// The walk waits until that thread returns from the outermost of them, so a
/// resource that such code creates loads, and a call or poll of the code of
/// such a page that starts during the walk waits until the walk ends. For a
/// walk of these functions that the code of a page of such a route rendered
/// as `Async` calls, a call or poll of the code of a page of such a route
/// rendered as `Async` on another thread that starts during that walk waits
/// until the walk ends. A walk on another thread that waits for the code of
/// the page that calls such a walk goes on once that code calls the walk, and
/// a resource that this page creates as it renders after that walk returned
/// loads. Do not call this function while holding a lock for which
/// application code that the adapter runs on another thread, in a call, poll
/// or destruction, can wait. In the same way, do not hold a lock for which the
/// app of a walk of these functions on another thread can wait while making
/// the adapter run one of the calls, polls and destructions in the list above,
/// for example by calling `LeptosRoutes::leptos_routes`, by polling or dropping
/// the future of `StaticRouteGenerator::try_generate`, or by dropping a service
/// or a value that the list names: that call, poll or destruction waits until
/// the walk ends.
///
/// The list above does not name these: the destruction of a
/// [`NtexRouteListing`] or a [`StaticRouteGenerator`] that the application
/// holds or drops, with the values of the application that it holds; the
/// destruction of a value of the application in a copy that the application
/// keeps itself; a walk of `RouteList::generate` of `leptos_router` that the
/// application calls directly, which is no walk of these functions.
/// [`try_init_executor`] says when a resource that a task of an executor
/// other than [`NtexExecutor`](crate::NtexExecutor) creates during a walk of
/// these functions on another thread does not load.
///
/// What this documentation says about walks and code on different threads
/// need not hold for a walk, nor for application code that the adapter runs,
/// on a thread whose thread-local values are being destroyed.
///
/// A walk of these functions that the app of a walk of these functions
/// calls on the same thread runs inside that walk, and its end clears the
/// flag for the rest of the enclosing walk: a resource that the app of the
/// enclosing walk creates once the inner walk returned loads. The routes
/// that this app renders once the inner walk returned are not in the list
/// that the enclosing walk returns.
///
/// The other `generate_route_list*` functions walk the app in the same way.
pub fn generate_route_list<IV>(
    app_fn: impl Fn() -> IV + 'static + Send + Clone,
) -> Vec<NtexRouteListing>
where
    IV: IntoView + 'static,
{
    walk(app_fn, None, || {})
}

/// Like [`generate_route_list`] but also returns a [`StaticRouteGenerator`]
/// for building prerendered HTML files for every [`SsrMode::Static`] route.
pub fn generate_route_list_with_ssg<IV>(
    app_fn: impl Fn() -> IV + 'static + Send + Clone,
) -> (Vec<NtexRouteListing>, StaticRouteGenerator)
where
    IV: IntoView + 'static,
{
    walk(app_fn, None, || {})
}

/// Like [`generate_route_list`] but lets you mark certain paths as excluded
/// so a custom handler can be mounted at that route.
pub fn generate_route_list_with_exclusions<IV>(
    app_fn: impl Fn() -> IV + 'static + Send + Clone,
    excluded_routes: Option<Vec<String>>,
) -> Vec<NtexRouteListing>
where
    IV: IntoView + 'static,
{
    walk(app_fn, excluded_routes, || {})
}

/// Combines [`generate_route_list_with_exclusions`] and
/// [`generate_route_list_with_ssg`].
///
/// Exclusions affect only the returned route **listings** (which paths get
/// registered as handlers): an excluded path is marked `exclude` so you can
/// mount a custom handler there. They do **not** narrow the
/// [`StaticRouteGenerator`]: it still prerenders every
/// `SsrMode::Static` route, including excluded ones. This mirrors the
/// reference `leptos_axum`/`leptos_actix` adapters; build the generator from a
/// filtered app if you need SSG to skip a route.
pub fn generate_route_list_with_exclusions_and_ssg<IV>(
    app_fn: impl Fn() -> IV + 'static + Send + Clone,
    excluded_routes: Option<Vec<String>>,
) -> (Vec<NtexRouteListing>, StaticRouteGenerator)
where
    IV: IntoView + 'static,
{
    walk(app_fn, excluded_routes, || {})
}

/// Attempts to install the ntex-backed executor with [`any_spawner`].
///
/// Most apps never need to call this — every rendering helper and
/// server-function handler in this crate performs the install lazily the
/// first time it runs. Call this explicitly when the app mixes multiple
/// runtimes (e.g. tokio + ntex, or two Leptos integrations) and you want
/// to fail fast at startup rather than discover the conflict under load.
///
/// Safe to call repeatedly: once this crate has installed its own
/// executor, later calls return `Ok(())` without touching
/// `any_spawner` again. If a foreign executor was already installed, the
/// `AlreadySet` result is cached so later lazy initialization does not
/// emit misleading diagnostics.
///
/// # Errors
///
/// Returns [`ExecutorError`](any_spawner::ExecutorError)'s `AlreadySet` variant
/// if an executor was installed outside this crate's initialization path.
/// Async work uses whichever
/// executor won the process-global installation. If it moves request work to
/// another thread, access to [`Request`](crate::Request) panics and its final
/// drop retains request state; see its thread-affinity contract.
///
/// A task that `any_spawner` hands to an executor other than
/// [`NtexExecutor`](crate::NtexExecutor), polled by that executor outside the
/// calls, polls and destructions in which the adapter runs application code,
/// can run while a route walk of [`generate_route_list`] on another thread
/// suppresses the loading of resources, and a resource that it creates then
/// does not load.
pub fn try_init_executor() -> Result<(), any_spawner::ExecutorError> {
    crate::entry::install()
}

/// Most general form of route list generation — lets you inject additional
/// values into the reactive context while the routes are being walked.
pub fn generate_route_list_with_exclusions_and_ssg_and_context<IV>(
    app_fn: impl Fn() -> IV + 'static + Send + Clone,
    excluded_routes: Option<Vec<String>>,
    additional_context: impl Fn() + 'static + Send + Clone,
) -> (Vec<NtexRouteListing>, StaticRouteGenerator)
where
    IV: IntoView + 'static,
{
    walk(app_fn, excluded_routes, additional_context)
}

/// What a `generate_route_list*` function returns of the listings and the
/// generator of its walk.
trait Walked: Sized {
    /// This result, and the generator when this result does not hold it.
    fn split(
        listings: Vec<NtexRouteListing>,
        generator: StaticRouteGenerator,
    ) -> (Self, Option<StaticRouteGenerator>);
}

impl Walked for Vec<NtexRouteListing> {
    fn split(
        listings: Vec<NtexRouteListing>,
        generator: StaticRouteGenerator,
    ) -> (Self, Option<StaticRouteGenerator>) {
        (listings, Some(generator))
    }
}

impl Walked for (Vec<NtexRouteListing>, StaticRouteGenerator) {
    fn split(
        listings: Vec<NtexRouteListing>,
        generator: StaticRouteGenerator,
    ) -> (Self, Option<StaticRouteGenerator>) {
        ((listings, generator), None)
    }
}

/// The values of the application that [`walk`] owns and does not return:
/// its `app_fn` and `additional_context`, and the generator when its result
/// does not hold it. Dropping it destroys each of them as a step of one
/// [`finish_all`](crate::owner::finish_all) batch.
struct Unreturned<A: 'static, C: 'static> {
    app_fn: Option<A>,
    additional_context: Option<C>,
    generator: Option<StaticRouteGenerator>,
}

impl<A: 'static, C: 'static> Drop for Unreturned<A, C> {
    fn drop(&mut self) {
        let generator = self.generator.take();
        let app_fn = self.app_fn.take();
        let additional_context = self.additional_context.take();
        crate::owner::finish_all([
            Box::new(move || drop(generator)) as Box<dyn FnOnce()>,
            Box::new(move || drop(app_fn)),
            Box::new(move || drop(additional_context)),
        ]);
    }
}

/// The walk of the `generate_route_list*` functions, which returns what
/// [`Walked::split`] keeps.
///
/// Its `app_fn`, its `additional_context` and the generator that
/// [`Walked::split`] does not keep are in an [`Unreturned`], which drops
/// after the other values of the walk, also when the app panics, inside the
/// [`exclusive`](crate::routes::walk_gate::exclusive) of the walk.
fn walk<W: Walked, IV>(
    app_fn: impl Fn() -> IV + 'static + Send + Clone,
    excluded_routes: Option<Vec<String>>,
    additional_context: impl Fn() + 'static + Send + Clone,
) -> W
where
    IV: IntoView + 'static,
{
    crate::routes::walk_gate::exclusive(move || {
        let mut unreturned = Unreturned {
            app_fn: Some(app_fn),
            additional_context: Some(AppContext::new(additional_context)),
            generator: None,
        };
        let app_fn = unreturned
            .app_fn
            .as_ref()
            .expect("owned until the walk returns");
        let additional_context = unreturned
            .additional_context
            .as_ref()
            .expect("owned until the walk returns");
        // One generated list and its generator share a runtime of their own, so
        // that listings composed by hand elsewhere in the process stay independent.
        let runtime = Arc::new(crate::static_routes::StaticRuntime::default());
        let (routes, generator) = crate::entry::traverse(|| {
            Environment::Discovery.provide(additional_context.by_ref());
            let routes = RouteList::generate(app_fn).unwrap_or_default();
            // The generator is created under the root Owner of the walk.
            let generator = StaticRouteGenerator::with_runtime(
                &routes,
                app_fn.clone(),
                additional_context.clone(),
                runtime.clone(),
            );
            (routes, generator)
        });

        let routes = routes
            .into_inner()
            .into_iter()
            .flat_map(IntoRouteListing::into_route_listing)
            .collect::<Vec<_>>();

        // An app without routes still serves the shell at `/`. Exclusions apply to
        // that synthetic listing too, so an excluded `/` leaves the root to a
        // custom handler.
        let mut routes = if routes.is_empty() {
            vec![Listed {
                path: "/".to_string(),
                mode: Default::default(),
                methods: vec![Method::Get],
                regenerate: Vec::new(),
                exclude: false,
            }]
        } else {
            routes
        };

        if let Some(excluded_routes) = &excluded_routes {
            routes.retain(|p| !excluded_routes.contains(&p.path))
        }

        let excluded = excluded_routes.into_iter().flatten().map(|path| Listed {
            path,
            mode: Default::default(),
            methods: Vec::new(),
            regenerate: Vec::new(),
            exclude: true,
        });

        let listings = routes
            .into_iter()
            .chain(excluded)
            .map(|listed| NtexRouteListing::of(listed, runtime.clone()))
            .collect();
        let (walked, discarded) = W::split(listings, generator);
        unreturned.generator = discarded;
        walked
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lets_expect::lets_expect;
    use std::sync::Mutex;

    // ----- to_ntex_path raw-segment edge cases ---------------------------
    // `to_ntex_path` runs AFTER `expand_optionals()`, so an `OptionalParam`
    // reaching it is a contract violation, and an empty-named `Param`/`Splat`
    // is degenerate input. Both used to fail SILENTLY: the leaked optional
    // dropped its whole segment (turning `/users/{id}` into a wrong-but-live
    // `/users/`), and an empty name emitted `{}` / `{}*` glued onto the
    // previous segment with no `/` separator. Neither shape is reachable
    // through the public route API (`generate_route_list` expands optionals first
    // and leptos never emits an empty segment name), so they are pinned here
    // directly against the private `NtexPath` trait.
    fn ntex_path(segments: Vec<PathSegment>) -> String {
        segments.to_ntex_path()
    }

    lets_expect! {
        expect(ntex_path(segments)) as the_raw_ntex_path {
            let segments = vec![
                PathSegment::Static("users".into()),
                PathSegment::Param("id".into()),
            ];

            to renders_a_param_with_its_leading_separator {
                equal("/users/{id}".to_string())
            }

            when an_optional_param_leaks_past_expansion {
                let segments = vec![
                    PathSegment::Static("users".into()),
                    PathSegment::OptionalParam("id".into()),
                ];
                to degrades_to_a_matchable_param_not_a_dropped_segment {
                    equal("/users/{id}".to_string())
                }
            }

            when a_splat_name_is_empty {
                let segments = vec![
                    PathSegment::Static("files".into()),
                    PathSegment::Splat("".into()),
                ];
                to keeps_the_segment_separator {
                    equal("/files/{}*".to_string())
                }
            }

            when a_param_name_is_empty {
                let segments = vec![
                    PathSegment::Static("a".into()),
                    PathSegment::Param("".into()),
                ];
                to keeps_the_segment_separator {
                    equal("/a/{}".to_string())
                }
            }

            // The intersection of the two degenerate axes: a LEAKED optional
            // with an EMPTY name. The separator must still be emitted (it is
            // driven by the segment kind, not the name), and the optional still
            // degrades to a `{}` param rather than vanishing.
            when a_leaked_optional_param_has_an_empty_name {
                let segments = vec![
                    PathSegment::Static("a".into()),
                    PathSegment::OptionalParam("".into()),
                ];
                to keeps_the_separator_and_degrades_to_an_empty_param {
                    equal("/a/{}".to_string())
                }
            }

            // `Unit` is the empty-tuple root-segment marker; it must contribute
            // no text at all, even when sandwiched between two real segments.
            when a_unit_segment_is_present {
                let segments = vec![
                    PathSegment::Static("a".into()),
                    PathSegment::Unit,
                    PathSegment::Param("id".into()),
                ];
                to contributes_no_text_to_the_path {
                    equal("/a/{id}".to_string())
                }
            }

            // A lone whole-path `Static` segment already carries its own
            // leading slash (see the comment on the guard above) — the
            // separator-insertion must not double it up.
            when a_static_segment_already_has_a_leading_slash {
                let segments = vec![PathSegment::Static("/about".into())];
                to keeps_the_single_leading_slash {
                    equal("/about".to_string())
                }
            }

            // The sibling of the three degenerate-name contexts above: an
            // empty `Static` segment must not push an extra separator beyond
            // what the following `Param` already adds.
            when a_static_segment_is_empty {
                let segments = vec![
                    PathSegment::Static("".into()),
                    PathSegment::Param("id".into()),
                ];
                to adds_no_extra_separator {
                    equal("/{id}".to_string())
                }
            }

            // The zero-segment boundary: no loop iterations must run at all.
            when the_segment_vector_is_empty {
                let segments: Vec<PathSegment> = vec![];
                to returns_an_empty_string {
                    equal(String::new())
                }
            }
        }
    }

    // ----- generate_route_list_with_exclusions_and_ssg_and_context -------
    // The "most general form" backing every public `generate_route_list*`
    // entry point. Two behaviors are otherwise untested anywhere in the
    // repo: (1) the `additional_context` closure actually runs during route
    // generation, and (2) the placeholder listing synthesized for an
    // excluded path carries the documented defaults (not leaked real route
    // data) alongside `exclude == true`.
    use leptos::prelude::*;

    #[component]
    fn ContextProbeApp() -> impl IntoView {
        leptos_meta::provide_meta_context();
        view! { <h1>"probe"</h1> }
    }

    // Runs `generate_route_list_with_exclusions_and_ssg_and_context`, marking
    // `ran` once `additional_context` executes inside route generation.
    fn context_ran_during_generation(excluded: Option<Vec<String>>) -> bool {
        let ran = Arc::new(Mutex::new(false));
        let ran_inner = ran.clone();
        let _ = crate::generate_route_list_with_exclusions_and_ssg_and_context(
            ContextProbeApp,
            excluded,
            move || {
                *ran_inner.lock().expect("ran mutex poisoned") = true;
            },
        );
        *ran.lock().expect("ran mutex poisoned")
    }

    lets_expect! {
        expect(context_ran_during_generation(None)) as whether_additional_context_ran {
            to runs_the_additional_context_closure_during_generation {
                be_true
            }
        }
    }

    // The excluded-tail placeholder listing: built directly from the
    // `excluded_routes` list, independent of whether that path also
    // happens to be a real route. Its `mode`/`methods`/`regenerate` must
    // stay the documented placeholder defaults while `exclude` is `true`.
    fn excluded_placeholder_listing() -> NtexRouteListing {
        let (routes, _generator) = crate::generate_route_list_with_exclusions_and_ssg_and_context(
            ContextProbeApp,
            Some(vec!["/not-a-real-route".to_string()]),
            || {},
        );
        routes
            .into_iter()
            .find(|listing| listing.exclude)
            .expect("an excluded placeholder listing must be present")
    }

    lets_expect! {
        expect(excluded_placeholder_listing()) as the_excluded_placeholder_listing {
            to carries_the_documented_placeholder_defaults {
                have(mode()) equal(SsrMode::default()),
                have(methods().collect::<Vec<_>>()) equal(Vec::<Method>::new()),
                have(regenerate.is_empty()) be_true,
                have(exclude) be_true,
            }
        }
    }
}

#[cfg(all(test, feature = "tracing"))]
#[path = "routes/path_event_specs.rs"]
mod path_event_specs;
