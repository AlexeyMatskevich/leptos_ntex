//! What `StaticRouteGenerator::try_generate` does with the only static route
//! of an app, for each form of its path: a segment of
//! `crate::routes::pattern_specs::prefixes`, the wildcard `*w` or no
//! wildcard, and a sequence of `crate::routes::pattern_specs::sequences`.
//! The walk of the app gives the route listings or none, and the generator
//! calls the `prerender_params` of the route for the first only.

use super::*;
use crate::StaticPolicyError;
use crate::routes::pattern_specs::{Segment, prefixes, sequences};
use leptos_router::{
    PathSegment, PossibleRouteMatch, WildcardSegment, static_routes::StaticParamsMap,
};
use lets_expect::lets_expect;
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

/// An app whose only route is the static route at `form`, whose
/// `prerender_params` count their calls in `calls` and give the value `k` to
/// each parameter and wildcard of the forms.
fn one_static_route(form: Form, calls: Arc<AtomicUsize>) -> impl IntoView {
    let route = StaticRoute::new().prerender_params(move || {
        calls.fetch_add(1, Ordering::SeqCst);
        async {
            ["x", "o", "w", "y", "z", "v"]
                .into_iter()
                .map(|name| (name.to_owned(), vec!["k".to_owned()]))
                .collect::<StaticParamsMap>()
        }
    });
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route path=form ssr=SsrMode::Static(route) view=|| "page" />
            </Routes>
        </Router>
    }
}

/// The files with the extension `html` below `directory`.
fn pages_below(directory: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    entries
        .flatten()
        .flat_map(|entry| {
            let path = entry.path();
            if path.is_dir() {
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

/// What `try_generate` did with the route at `form` against its listings,
/// when that is not what it does with a route that has listings or with
/// one that has none.
async fn disagreement(form: Form) -> Option<String> {
    let root = temp_site_root("static_route_forms");
    let calls = Arc::new(AtomicUsize::new(0));
    let app = {
        let form = form.clone();
        let calls = calls.clone();
        move || one_static_route(form.clone(), calls.clone())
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
    let called = calls.load(Ordering::SeqCst) > before;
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
        !called && pages.is_empty() && refused
    } else {
        let unlisted = generated.as_ref().err().is_some_and(|error| {
            error
                .failures()
                .iter()
                .any(|(_, error)| matches!(error, StaticPolicyError::UnlistedRoute))
        });
        called && !unlisted
    };
    (!agrees).then(|| {
        format!(
            "{name}: {} listings, prerender_params called: {called}, pages: {pages:?}, result: {generated:?}",
            listings.len()
        )
    })
}

/// The forms of [`forms`] for which [`disagreement`] gives a text, with
/// that text. A panic of `leptos_router` while it resolves the paths of a
/// route with an optional parameter is not printed.
fn disagreements() -> Vec<String> {
    support::panics::quiet(|| {
        support::runtime::system(
            "ntex",
            ntex::rt::Builder::testing,
            crate::RequestRuntime::new(ntex::rt::DefaultRuntime),
        )
        .block_on(async {
            let mut found = Vec::new();
            for form in forms() {
                found.extend(disagreement(form).await);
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
