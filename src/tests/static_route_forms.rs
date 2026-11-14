//! What `StaticRouteGenerator::try_generate` does with the only static route
//! of an app, for each form of its path: a segment of
//! `crate::routes::pattern_specs::prefixes`, the wildcard `*w` or no
//! wildcard, and a sequence of `crate::routes::pattern_specs::sequences`,
//! and for each [`Params`] of the route. The walk of the app gives the route
//! listings or none, and the generator calls the `prerender_params` of the
//! route for the first only.

use super::*;
use crate::StaticPolicyError;
use crate::path::ArtifactPath;
use crate::routes::pattern_specs::{Segment, prefixes, sequences};
use leptos_router::{
    ExpandOptionals, PathSegment, PossibleRouteMatch, RouteListing, WildcardSegment,
    static_routes::StaticParamsMap,
};
use lets_expect::lets_expect;
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The path of the route: the segment before the wildcard, the wildcard or
/// `()`, and the two segments after it.
type Form = (Segment, Segment, Segment, Segment);

/// Each form of a prefix of [`prefixes`], the wildcard `*w` or `()`, and a
/// sequence of [`sequences`].
fn forms() -> Vec<Form> {
    let wildcards = || {
        [
            Arc::new(WildcardSegment("w")) as Segment,
            Arc::new(()) as Segment,
        ]
    };
    prefixes()
        .into_iter()
        .flat_map(|prefix| {
            wildcards().into_iter().flat_map(move |wildcard| {
                let prefix = prefix.clone();
                sequences()
                    .into_iter()
                    .map(move |(first, second)| (prefix.clone(), wildcard.clone(), first, second))
            })
        })
        .collect()
}

/// The prerendered parameters of the route of a form.
#[derive(Clone, Copy, Debug)]
enum Params {
    /// The route has no `prerender_params`.
    Absent,
    /// Each parameter and wildcard of the forms has the value `k`.
    OneValue,
    /// Each parameter and wildcard of the forms has the values `k`, `k` and
    /// `%6B`, which name one page.
    RepeatedAndRespelled,
}

impl Params {
    /// The map that the `prerender_params` of the route give, or `None`
    /// when the route has none.
    fn map(self) -> Option<StaticParamsMap> {
        let values: &[&str] = match self {
            Params::Absent => return None,
            Params::OneValue => &["k"],
            Params::RepeatedAndRespelled => &["k", "k", "%6B"],
        };
        Some(
            ["x", "o", "w", "y", "z", "v"]
                .into_iter()
                .map(|name| {
                    let values = values.iter().map(|value| (*value).to_owned()).collect();
                    (name.to_owned(), values)
                })
                .collect(),
        )
    }
}

/// A static route whose `prerender_params`, when `map` is `Some`, count
/// their calls in `calls` and give `map`.
fn static_route(map: Option<StaticParamsMap>, calls: Arc<AtomicUsize>) -> StaticRoute {
    match map {
        None => StaticRoute::new(),
        Some(map) => StaticRoute::new().prerender_params(move || {
            calls.fetch_add(1, Ordering::SeqCst);
            std::future::ready(map.clone())
        }),
    }
}

/// An app whose only route is the static route at `form` with the
/// prerendered parameters `params`, which count their calls in `calls`.
fn one_static_route(form: Form, params: Params, calls: Arc<AtomicUsize>) -> impl IntoView {
    let route = static_route(params.map(), calls);
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route path=form ssr=SsrMode::Static(route) view=|| "page" />
            </Routes>
        </Router>
    }
}

/// The files with the extension `html` below `directory`, outside the
/// directory `.leptos-static-metadata`.
fn pages_below(directory: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    entries
        .flatten()
        .flat_map(|entry| {
            let path = entry.path();
            if entry.file_name() == ".leptos-static-metadata" {
                Vec::new()
            } else if path.is_dir() {
                pages_below(&path)
            } else if path
                .extension()
                .is_some_and(|extension| extension == "html")
            {
                vec![path]
            } else {
                Vec::new()
            }
        })
        .collect()
}

/// The pages that `leptos_router` resolves for the expansions of the
/// optional parameters of `segments` with `params`: the number of distinct
/// pages of the paths that [`ArtifactPath::parse`] accepts, and the paths
/// that it refuses.
async fn upstream_pages(segments: &[PathSegment], params: Params) -> (usize, BTreeSet<String>) {
    let route = static_route(params.map(), Arc::new(AtomicUsize::new(0)));
    let mut pages = HashSet::new();
    let mut refused = BTreeSet::new();
    for expansion in segments.to_vec().expand_optionals() {
        let listing = RouteListing::new(expansion, SsrMode::Static(route.clone()), [], []);
        for path in listing.into_static_paths().await.unwrap_or_default() {
            let path = path.to_string();
            match ArtifactPath::parse(&path) {
                Ok(artifact) => {
                    pages.insert(artifact.route().as_str().to_owned());
                }
                Err(_) => {
                    refused.insert(path);
                }
            }
        }
    }
    (pages.len(), refused)
}

/// What `try_generate` did with the route at `form` and `params` against
/// its listings, when that is not what it does with a route that has
/// listings or with one that has none.
async fn disagreement(form: Form, params: Params) -> Option<String> {
    let root = temp_site_root("static_route_forms");
    let calls = Arc::new(AtomicUsize::new(0));
    let app = {
        let form = form.clone();
        let calls = calls.clone();
        move || one_static_route(form.clone(), params, calls.clone())
    };
    let (listings, generator) = crate::generate_route_list_with_ssg(app);
    let before = calls.load(Ordering::SeqCst);
    let generated = generator
        .try_generate(
            &LeptosOptions::builder()
                .output_name("static_route_forms")
                .site_root(root.to_string_lossy().into_owned())
                .site_pkg_dir("pkg")
                .build(),
        )
        .await;
    let called = calls.load(Ordering::SeqCst) - before;
    let pages = pages_below(&root);
    let mut segments = vec![PathSegment::Static("".into())];
    form.generate_path(&mut segments);
    let name = format!("{segments:?}");
    let agrees = if listings.is_empty() {
        let refused = matches!(
            &generated,
            Err(error) if error.completed() == 0
                && matches!(error.failures(), [(failed, StaticPolicyError::UnlistedRoute)] if *failed == name)
        );
        called == 0 && pages.is_empty() && refused
    } else {
        let (upstream, refused) = upstream_pages(&segments, params).await;
        let (completed, failures) = match &generated {
            Ok(report) => (report.completed, &[][..]),
            Err(error) => (error.completed(), error.failures()),
        };
        let mut failed: Vec<&str> = failures.iter().map(|(path, _)| path.as_str()).collect();
        failed.sort_unstable();
        let invalid = failures
            .iter()
            .all(|(_, error)| matches!(error, StaticPolicyError::InvalidPath));
        called == usize::from(params.map().is_some())
            && completed == upstream
            && pages.len() == upstream
            && failed == refused.iter().map(String::as_str).collect::<Vec<_>>()
            && invalid
    };
    (!agrees).then(|| {
        format!(
            "{name} with {params:?}: {} listings, prerender_params called {called} times, pages: {pages:?}, result: {generated:?}",
            listings.len()
        )
    })
}

/// The forms of [`forms`] and the [`Params`] for which [`disagreement`]
/// gives a text, with that text.
fn disagreements() -> Vec<String> {
    support::panics::under(0, || {
        support::runtime::system(
            "ntex",
            ntex::rt::Builder::testing,
            crate::RequestRuntime::new(ntex::rt::DefaultRuntime),
        )
        .block_on(async {
            let mut found = Vec::new();
            for form in forms() {
                for params in [
                    Params::Absent,
                    Params::OneValue,
                    Params::RepeatedAndRespelled,
                ] {
                    found.extend(disagreement(form.clone(), params).await);
                }
            }
            found
        })
    })
}

lets_expect! {
    expect(disagreements()) as the_static_routes_whose_generation_disagrees_with_their_listings {
        to are_none { equal(Vec::<String>::new()) }
    }
}
