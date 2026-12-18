//! The patterns at which `generate_route_list` and `LeptosRoutes` register
//! the routes of a Leptos app, read through the public surface.
//!
//! The forms of [`Form`] are routes of one segment after a static `/p`, or of
//! one static segment, whose name or text is taken from the characters that
//! a path holds without percent-encoding ([`PATH_CHARACTERS`]) in three
//! positions ([`spellings`]), static segments whose texts hold
//! percent-encoded octets ([`ENCODED_TEXTS`]) or an encoded `%` before the
//! hex digits of an octet beyond ASCII ([`encoded_percent_texts`]), the
//! forms of a wildcard after
//! a static segment and before each segment of [`After`], a wildcard after
//! a static segment ([`Form::WildcardAfter`]), a wildcard at the root, routes of two segments after `/p` that the adapter would name alike
//! ([`pairs`]), routes nested in a parent route whose path ends with `/`
//! ([`Form::UnderASlash`]), and static segments whose texts are those of
//! the tables of `static_texts` ([`walked_unlike`]). A path with a trailing
//! slash after a static segment is outside these tables.
//!
//! The URLs that the Leptos router matches are read from the same app behind
//! one route at `/{tail}*` that renders it ([`matched_by_leptos`]); the URLs
//! that the listings serve, from the app that `LeptosRoutes` registers alone,
//! whose answer to a URL that no resource takes is the empty `404` of ntex.

use crate::LeptosRoutes;
use crate::routes::pattern_specs::{Outcome, TextClass, other_static_texts, static_texts};
use crate::tests::Answered;
use leptos::config::LeptosOptions;
use leptos::prelude::*;
use leptos_router::{
    Method as Listed, ParamSegment, PossibleRouteMatch, StaticSegment, WildcardSegment,
    components::{Outlet, ParentRoute, Route, Router, Routes},
    path,
};
use lets_expect::*;
use ntex::http::{Method, header};
use ntex::web::{App, HttpResponse, test};
use std::sync::Arc;

/// The characters that a segment of a path holds without percent-encoding,
/// other than letters and digits.
const PATH_CHARACTERS: [char; 17] = [
    '-', '.', '_', '~', '!', '$', '&', '\'', '(', ')', '*', '+', ',', ';', '=', ':', '@',
];

/// Texts of static segments with percent-encoded octets, each in the
/// canonical spelling of a path, outside which a page is not rendered.
const ENCODED_TEXTS: [&str; 3] = ["a%20b", "caf%C3%A9", "a%2Fb"];

/// Texts of static segments of `a`, `%25` and the uppercase hex digits of
/// every eighth octet beyond ASCII and of `0xFE` and `0xFF`, which no
/// character of UTF-8 holds.
fn encoded_percent_texts() -> Vec<&'static str> {
    (0x80..=0xFFu8)
        .filter(|octet| octet % 8 == 0 || *octet >= 0xFE)
        .map(|octet| &*Box::leak(format!("a%25{octet:02X}").into_boxed_str()))
        .collect()
}

/// What the page of a route renders.
const PAGE: &str = "ROUTE-MARKER";
/// What the page of the static route `/files` of [`Form::PrefixAndWildcard`]
/// renders.
const PREFIX_PAGE: &str = "PREFIX-MARKER";
/// What the fallback of the routes renders.
const FALLBACK: &str = "FALLBACK-MARKER";
/// What the route that the application registers itself answers.
const OWN: &str = "OWN-ROUTE";

/// A route of the app of [`app`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Form {
    /// `(StaticSegment("p"), ParamSegment(name))`.
    Param(&'static str),
    /// `(StaticSegment("p"), WildcardSegment(name))`.
    Wildcard(&'static str),
    /// `StaticSegment(text)`.
    Static(&'static str),
    /// `(StaticSegment("files"), WildcardSegment("rest"), after)`, in one
    /// route or in a parent route `path!("/files/*rest")` and its child.
    WildcardBefore(After, Nesting),
    /// `path!("/*any")`.
    RootWildcard,
    /// `path!("/files/*rest")`.
    FilesWildcard,
    /// `path!("/files")` and `path!("/files/*rest")`.
    PrefixAndWildcard,
    /// A child route under `path!("/blog/")`, or under `path!("blog/")`
    /// under `path!("/a/")`.
    UnderASlash(Child, Parents),
    /// `(StaticSegment("p"), first, second)`.
    Pair(Part, Part),
    /// `(StaticSegment(text), WildcardSegment("rest"))`.
    WildcardAfter(&'static str),
}

/// An app whose routes are `form`, with a page that renders [`PAGE`] and a
/// fallback that renders [`FALLBACK`].
fn app(form: Form) -> impl Fn() -> AnyView + Clone + Send + 'static {
    move || {
        let fallback = || view! { <h1>{FALLBACK}</h1> };
        let page = || view! { <h1>{PAGE}</h1> };
        match form {
            Form::Param(name) => view! {
                <Router><Routes fallback>
                    <Route path=(StaticSegment("p"), ParamSegment(name)) view=page/>
                </Routes></Router>
            }
            .into_any(),
            Form::Wildcard(name) => view! {
                <Router><Routes fallback>
                    <Route path=(StaticSegment("p"), WildcardSegment(name)) view=page/>
                </Routes></Router>
            }
            .into_any(),
            Form::Static(text) => view! {
                <Router><Routes fallback>
                    <Route path=StaticSegment(text) view=page/>
                </Routes></Router>
            }
            .into_any(),
            Form::WildcardBefore(after, Nesting::OneRoute) => view! {
                <Router><Routes fallback>
                    <Route path=(StaticSegment("files"), WildcardSegment("rest"), after.segment()) view=page/>
                </Routes></Router>
            }
            .into_any(),
            Form::WildcardBefore(after, Nesting::ParentAndChild) => view! {
                <Router><Routes fallback>
                    <ParentRoute path=path!("/files/*rest") view=Outlet>
                        <Route path=after.segment() view=page/>
                    </ParentRoute>
                </Routes></Router>
            }
            .into_any(),
            Form::RootWildcard => view! {
                <Router><Routes fallback>
                    <Route path=path!("/*any") view=page/>
                </Routes></Router>
            }
            .into_any(),
            Form::FilesWildcard => view! {
                <Router><Routes fallback>
                    <Route path=path!("/files/*rest") view=page/>
                </Routes></Router>
            }
            .into_any(),
            Form::PrefixAndWildcard => view! {
                <Router><Routes fallback>
                    <Route path=path!("/files") view=|| view! { <h1>{PREFIX_PAGE}</h1> }/>
                    <Route path=path!("/files/*rest") view=page/>
                </Routes></Router>
            }
            .into_any(),
            Form::UnderASlash(child, Parents::One) => view! {
                <Router><Routes fallback>
                    <ParentRoute path=path!("/blog/") view=Outlet>
                        <Route path=child.segment() view=page/>
                    </ParentRoute>
                </Routes></Router>
            }
            .into_any(),
            Form::Pair(first, second) => view! {
                <Router><Routes fallback>
                    <Route path=(StaticSegment("p"), first.segment(), second.segment()) view=page/>
                </Routes></Router>
            }
            .into_any(),
            Form::WildcardAfter(text) => view! {
                <Router><Routes fallback>
                    <Route path=(StaticSegment(text), WildcardSegment("rest")) view=page/>
                </Routes></Router>
            }
            .into_any(),
            Form::UnderASlash(child, Parents::Two) => view! {
                <Router><Routes fallback>
                    <ParentRoute path=path!("/a/") view=Outlet>
                        <ParentRoute path=path!("blog/") view=Outlet>
                            <Route path=child.segment() view=page/>
                        </ParentRoute>
                    </ParentRoute>
                </Routes></Router>
            }
            .into_any(),
        }
    }
}

/// The segment after the wildcard of [`Form::WildcardBefore`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum After {
    /// `StaticSegment("edit")`.
    Text,
    /// `StaticSegment("/")`.
    Slash,
    /// `StaticSegment("")`.
    Empty,
    /// `ParamSegment("id")`.
    Param,
    /// `WildcardSegment("more")`.
    Wildcard,
}

impl After {
    const ALL: [Self; 5] = [
        Self::Text,
        Self::Slash,
        Self::Empty,
        Self::Param,
        Self::Wildcard,
    ];

    /// The segment that this value names.
    fn segment(self) -> Arc<dyn PossibleRouteMatch + Send + Sync> {
        match self {
            Self::Text => Arc::new(StaticSegment("edit")),
            Self::Slash => Arc::new(StaticSegment("/")),
            Self::Empty => Arc::new(StaticSegment("")),
            Self::Param => Arc::new(ParamSegment("id")),
            Self::Wildcard => Arc::new(WildcardSegment("more")),
        }
    }
}

/// The child route of [`Form::UnderASlash`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Child {
    /// `path!("post")`.
    Text,
    /// `path!(":id")`.
    Param,
    /// `path!(":id?")`.
    OptionalParam,
    /// `path!("*rest")`.
    Wildcard,
    /// `path!("")`.
    Empty,
}

impl Child {
    const ALL: [Self; 5] = [
        Self::Text,
        Self::Param,
        Self::OptionalParam,
        Self::Wildcard,
        Self::Empty,
    ];

    /// The path of the child route that this value names.
    fn segment(self) -> Arc<dyn PossibleRouteMatch + Send + Sync> {
        match self {
            Self::Text => Arc::new(path!("post")),
            Self::Param => Arc::new(path!(":id")),
            Self::OptionalParam => Arc::new(path!(":id?")),
            Self::Wildcard => Arc::new(path!("*rest")),
            Self::Empty => Arc::new(path!("")),
        }
    }
}

/// The parent routes of [`Form::UnderASlash`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Parents {
    /// `path!("/blog/")`.
    One,
    /// `path!("/a/")` and, under it, `path!("blog/")`.
    Two,
}

/// A segment of [`Form::Pair`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// `StaticSegment(text)`.
    Text(&'static str),
    /// `ParamSegment(name)`.
    Param(&'static str),
}

impl Part {
    /// The segment that this value names.
    fn segment(self) -> Arc<dyn PossibleRouteMatch + Send + Sync> {
        match self {
            Self::Text(text) => Arc::new(StaticSegment(text)),
            Self::Param(name) => Arc::new(ParamSegment(name)),
        }
    }

    /// The segment of a URL that this value takes.
    fn url(self) -> &'static str {
        match self {
            Self::Text(text) => text,
            Self::Param(_) => "v",
        }
    }
}

/// The forms of two segments after `/p` whose names are the same, are the
/// same once written in a pattern, or are the name that the adapter gives a
/// static text written as a parameter, and of two such static texts.
fn pairs() -> Vec<Form> {
    vec![
        Form::Pair(Part::Param("id"), Part::Param("id")),
        Form::Pair(Part::Param("a-b"), Part::Param("a_b")),
        Form::Pair(Part::Param(""), Part::Param("_")),
        Form::Pair(Part::Text("a%7Bb"), Part::Text("c%7Bd")),
        Form::Pair(Part::Text("a%7Bb"), Part::Param("_")),
    ]
}

/// Where [`Form::WildcardBefore`] holds the segment after its wildcard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Nesting {
    /// In the route of the wildcard.
    OneRoute,
    /// In a child of the route of the wildcard.
    ParentAndChild,
}

/// `c` before, inside and after other letters, as a `&'static str` each.
fn spellings(c: char) -> [&'static str; 3] {
    [format!("{c}a"), format!("a{c}b"), format!("a{c}")].map(|s| &*Box::leak(s.into_boxed_str()))
}

/// The names of the parameters and wildcards of the tables: [`spellings`]
/// of each of [`PATH_CHARACTERS`], a name that begins with a digit and the
/// empty name.
fn names() -> Vec<&'static str> {
    PATH_CHARACTERS
        .into_iter()
        .flat_map(spellings)
        .chain(["1st", ""])
        .collect()
}

/// The texts of the static segments of the tables: [`spellings`] of each of
/// [`PATH_CHARACTERS`].
fn texts() -> Vec<&'static str> {
    PATH_CHARACTERS.into_iter().flat_map(spellings).collect()
}

/// A kind of URL asked of a form.
#[derive(Clone, Copy, Debug)]
enum Url {
    /// The URL that the route names, with one segment for a parameter or a
    /// wildcard.
    Exact,
    /// The prefix of a wildcard without a trailing slash.
    EmptyTailWithoutASlash,
    /// The prefix of a wildcard with a trailing slash.
    EmptyTailWithASlash,
    /// Two segments for a parameter or a wildcard.
    DeepTail,
    /// A URL that differs from the route in its last segment.
    Sibling,
    /// The URL that the route names, with `%` in place of each `%25`.
    EncodedPercentSignsAsTheyAre,
    /// A path of one to three segments of `files`, `v` and `edit`.
    Composed,
    /// The path of the parent routes of [`Form::UnderASlash`], or a path
    /// below it.
    BelowTheParent,
    /// A path below the parent routes of [`Form::UnderASlash`] with `//`
    /// after their path.
    DoubledSlash,
}

/// The URLs asked of `form`.
fn urls(form: Form) -> Vec<(Url, String)> {
    match form {
        Form::Param(_) => vec![
            (Url::Exact, "/p/v".to_owned()),
            (Url::DeepTail, "/p/v/w".to_owned()),
            (Url::Sibling, "/q/v".to_owned()),
        ],
        Form::Wildcard(_) => vec![
            (Url::Exact, "/p/v".to_owned()),
            (Url::EmptyTailWithoutASlash, "/p".to_owned()),
            (Url::EmptyTailWithASlash, "/p/".to_owned()),
            (Url::DeepTail, "/p/v/w".to_owned()),
            (Url::Sibling, "/q/v".to_owned()),
        ],
        Form::Static(text) => {
            let mut urls = vec![
                (Url::Exact, format!("/{text}")),
                (Url::Sibling, format!("/{text}x")),
            ];
            if text.contains("%25") {
                urls.push((
                    Url::EncodedPercentSignsAsTheyAre,
                    format!("/{}", text.replace("%25", "%")),
                ));
            }
            urls
        }
        Form::Pair(first, second) => {
            let (first, second) = (first.url(), second.url());
            vec![
                (Url::Exact, format!("/p/{first}/{second}")),
                (Url::DeepTail, format!("/p/{first}/{second}/w")),
                (Url::Sibling, format!("/q/{first}/{second}")),
            ]
        }
        Form::WildcardBefore(..) => {
            let mut paths = vec![String::new()];
            let mut urls = Vec::new();
            for _ in 0..3 {
                paths = paths
                    .iter()
                    .flat_map(|path| {
                        ["files", "v", "edit"].map(|segment| format!("{path}/{segment}"))
                    })
                    .collect();
                urls.extend(paths.iter().flat_map(|path| {
                    [
                        (Url::Composed, path.clone()),
                        (Url::Composed, format!("{path}/")),
                    ]
                }));
            }
            urls
        }
        Form::FilesWildcard | Form::PrefixAndWildcard => vec![
            (Url::Exact, "/files/v".to_owned()),
            (Url::EmptyTailWithoutASlash, "/files".to_owned()),
            (Url::EmptyTailWithASlash, "/files/".to_owned()),
            (Url::DeepTail, "/files/v/w".to_owned()),
            (Url::Sibling, "/q/v".to_owned()),
        ],
        Form::WildcardAfter(text) => vec![
            (Url::Exact, format!("/{text}/v")),
            (Url::EmptyTailWithoutASlash, format!("/{text}")),
            (Url::EmptyTailWithASlash, format!("/{text}/")),
            (Url::DeepTail, format!("/{text}/v/w")),
            (Url::Sibling, "/q/v".to_owned()),
        ],
        Form::RootWildcard => vec![
            (Url::Exact, "/v".to_owned()),
            (Url::EmptyTailWithASlash, "/".to_owned()),
            (Url::DeepTail, "/v/w".to_owned()),
        ],
        Form::UnderASlash(child, parents) => {
            let above = match parents {
                Parents::One => "",
                Parents::Two => "/a",
            };
            let mut urls: Vec<(Url, String)> =
                ["/blog", "/blog/", "/blog/post", "/blog/v", "/blog/v/w"]
                    .into_iter()
                    .map(|path| (Url::BelowTheParent, format!("{above}{path}")))
                    .chain([(Url::Sibling, format!("{above}/q/post"))])
                    .collect();
            if child != Child::Wildcard {
                urls.extend(
                    ["/blog//post", "/blog//v"]
                        .map(|path| (Url::DoubledSlash, format!("{above}{path}"))),
                );
            }
            urls
        }
    }
}

/// The paths of `listings` that `ResourceDef::new` of ntex-router panics
/// on.
///
/// It runs outside the runtime of the leaves, whose panic count it would
/// otherwise change.
fn refused(listings: &[crate::NtexRouteListing]) -> Vec<String> {
    listings
        .iter()
        .map(|listing| listing.path().to_owned())
        .filter(|path| {
            crate::tests::support::panics::quiet(|| {
                std::panic::catch_unwind(|| ntex::router::ResourceDef::new(path.as_str()))
            })
            .is_err()
        })
        .collect()
}

/// For each form of `forms` whose listings have a path that
/// `ResourceDef::new` panics on, the form and those paths.
fn refused_forms(forms: &[Form]) -> Vec<String> {
    forms
        .iter()
        .filter_map(|&form| {
            let refused = refused(&crate::generate_route_list(app(form)));
            (!refused.is_empty()).then(|| format!("{form:?}: {refused:?}"))
        })
        .collect()
}

/// Each URL of [`urls`] of each form of `forms` at which the Leptos router
/// matches the route of the form and no listing serves it, or a listing
/// serves it and the Leptos router does not match it, and each form whose
/// listings ntex-router refuses ([`refused_forms`]).
fn mismatches(forms: Vec<Form>) -> Vec<String> {
    let mut found = refused_forms(&forms);
    let registered = forms
        .into_iter()
        .map(|form| (form, crate::generate_route_list(app(form))))
        .filter(|(_, listings)| refused(listings).is_empty())
        .collect::<Vec<_>>();
    found.extend(crate::tests::support::runtime::run(move || async move {
        let mut found = Vec::new();
        for (form, listings) in registered {
            let leptos = test::init_service(App::new().route(
                "/{tail}*",
                crate::render_app_to_stream(app(form), Listed::Get),
            ))
            .await;
            let listed = test::init_service(App::new().leptos_routes(listings, app(form))).await;
            for (url, uri) in urls(form) {
                let request = || test::TestRequest::with_uri(&uri).to_request();
                let matched = String::from_utf8(
                    test::read_body(test::call_service(&leptos, request()).await)
                        .await
                        .to_vec(),
                )
                .unwrap()
                .contains(PAGE);
                let served = !test::read_body(test::call_service(&listed, request()).await)
                    .await
                    .is_empty();
                if matched != served {
                    found.push(format!(
                        "{form:?} {url:?} {uri}: the Leptos router matches it: {matched}, a listing \
                         serves it: {served}"
                    ));
                }
            }
        }
        found
    }));
    found
}

/// Each text of `cases` whose route, a static segment of that text, the walk
/// does not treat as the case says, with what it does: for
/// [`Outcome::Served`], `generate_route_list` gives the route a listing,
/// `/<text>` parses as a `Url` request target with that path, and `GET /<text>` to the
/// routes that `LeptosRoutes` registers for the listing renders [`PAGE`];
/// for [`Outcome::Unlisted`], `generate_route_list` gives no listing.
fn walked_unlike(cases: Vec<(String, Outcome)>) -> Vec<String> {
    let mut found = Vec::new();
    let mut served = Vec::new();
    for (text, outcome) in cases {
        let text: &'static str = Box::leak(text.into_boxed_str());
        let listings = crate::generate_route_list(app(Form::Static(text)));
        let paths: Vec<&str> = listings.iter().map(|listing| listing.path()).collect();
        match outcome {
            Outcome::Unlisted if !listings.is_empty() => {
                found.push(format!("{text:?}: listed at {paths:?}"));
            }
            Outcome::Unlisted => {}
            Outcome::Served if listings.is_empty() => {
                found.push(format!("{text:?}: not listed"));
            }
            Outcome::Served => {
                let uri = format!("/{text}");
                if ntex::url::Url::parse_target(ntex::util::ByteString::from(uri.as_str()))
                    .is_ok_and(|parsed| parsed.path().as_str() == uri)
                {
                    served.push((text, uri, listings));
                } else {
                    found.push(format!("{text:?}: {uri:?} is not the path of a Uri"));
                }
            }
        }
    }
    found.extend(crate::tests::support::runtime::run(move || async move {
        let mut found = Vec::new();
        for (text, uri, listings) in served {
            let form = Form::Static(text);
            let listed = test::init_service(App::new().leptos_routes(listings, app(form))).await;
            let response =
                test::call_service(&listed, test::TestRequest::with_uri(&uri).to_request()).await;
            let status = response.status().as_u16();
            let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
            if !body.contains(PAGE) {
                found.push(format!("{text:?}: GET {uri} answered {status} {body:?}"));
            }
        }
        found
    }));
    found
}

/// The path of each listing of the app of `form`.
fn listing_paths(form: Form) -> Vec<String> {
    crate::generate_route_list(app(form))
        .into_iter()
        .map(|listing| listing.path().to_owned())
        .collect()
}

/// The path of each listing that is not excluded, for the app of `form`
/// with the exclusion `excluded`.
fn active_paths(form: Form, excluded: &str) -> Vec<String> {
    crate::generate_route_list_with_exclusions(app(form), Some(vec![excluded.to_owned()]))
        .into_iter()
        .filter(|listing| !listing.exclude)
        .map(|listing| listing.path().to_owned())
        .collect()
}

lets_expect! {
    expect(listing_paths(form)) as the_path_of_the_listing_of_a_route {
        let form = Form::Param("post_id");

        to is_the_name_of_its_parameter_in_braces { equal(vec!["/p/{post_id}".to_owned()]) }

        when the_name_is_alphabetic_outside_ascii {
            let form = Form::Param("имя");
            to is_that_name_in_braces { equal(vec!["/p/{имя}".to_owned()]) }
        }
        when the_name_holds_a_dash {
            let form = Form::Param("post-id");
            to replaces_the_dash_with_an_underscore { equal(vec!["/p/{post_id}".to_owned()]) }
        }
        when the_name_holds_a_dot {
            let form = Form::Param("file.ext");
            to replaces_the_dot_with_an_underscore { equal(vec!["/p/{file_ext}".to_owned()]) }
        }
        when the_name_holds_a_tilde {
            let form = Form::Param("a~b");
            to replaces_the_tilde_with_an_underscore { equal(vec!["/p/{a_b}".to_owned()]) }
        }
        when the_name_holds_an_at_sign {
            let form = Form::Param("a@b");
            to replaces_the_at_sign_with_an_underscore { equal(vec!["/p/{a_b}".to_owned()]) }
        }
        when the_name_holds_a_colon {
            let form = Form::Param("id:x");
            to replaces_the_colon_with_an_underscore { equal(vec!["/p/{id_x}".to_owned()]) }
        }
        when the_name_holds_a_closing_brace {
            let form = Form::Param("a}b");
            to replaces_the_brace_with_an_underscore { equal(vec!["/p/{a_b}".to_owned()]) }
        }
        when the_name_begins_with_a_digit {
            let form = Form::Param("1st");
            to puts_an_underscore_before_it { equal(vec!["/p/{_1st}".to_owned()]) }
        }
        when the_name_is_empty {
            let form = Form::Param("");
            to is_an_underscore { equal(vec!["/p/{_}".to_owned()]) }
        }
        when the_route_is_a_static_segment_with_a_percent_encoded_space {
            let form = Form::Static("a%20b");
            to is_the_text_with_the_space { equal(vec!["/a b".to_owned()]) }
        }
        when the_route_is_a_wildcard_with_an_empty_name {
            let form = Form::Wildcard("");
            to is_an_underscore_as_a_tail_match { equal(vec!["/p/{_}*".to_owned()]) }
        }
        when the_route_has_two_parameters_whose_names_are_the_same_once_written {
            let form = Form::Pair(Part::Param("a-b"), Part::Param("a_b"));
            to adds_an_underscore_to_the_second_name { equal(vec!["/p/{a_b}/{a_b_}".to_owned()]) }
        }
        when the_route_has_two_static_texts_with_an_opening_brace {
            let form = Form::Pair(Part::Text("a%7Bb"), Part::Text("c%7Bd"));
            to names_the_second_regex_with_two_underscores {
                equal(vec!["/p/{_:a\\x7Bb}/{__:c\\x7Bd}".to_owned()])
            }
        }
        when a_static_segment_with_text_follows_the_wildcard_of_the_route {
            let form = Form::WildcardBefore(After::Text, Nesting::OneRoute);
            to are_none { equal(Vec::<String>::new()) }
        }
        when another_wildcard_follows_the_wildcard_of_the_route {
            let form = Form::WildcardBefore(After::Wildcard, Nesting::OneRoute);
            to is_the_first_wildcard_as_a_tail_match { equal(vec!["/files/{rest}*".to_owned()]) }
        }
    }

    expect(active_paths(form, excluded)) as the_listings_left_by_an_exclusion {
        let form = Form::Param("post-id");
        let excluded = "/posts/none";

        to keep_the_listing_of_another_path { equal(vec!["/p/{post_id}".to_owned()]) }

        when it_names_the_path_of_the_listing {
            let excluded = "/p/{post_id}";
            to drop_the_listing { equal(Vec::<String>::new()) }
        }
        when it_names_the_name_of_the_route_unchanged {
            let excluded = "/p/{post-id}";
            to keep_the_listing { equal(vec!["/p/{post_id}".to_owned()]) }
        }
        when it_names_the_route_as_leptos_writes_it {
            let excluded = "/p/:post-id";
            to keep_the_listing { equal(vec!["/p/{post_id}".to_owned()]) }
        }
        when it_names_the_path_of_the_listing_without_its_last_segment {
            let excluded = "/p";
            to keep_the_listing { equal(vec!["/p/{post_id}".to_owned()]) }
        }
        when it_names_a_path_that_begins_with_the_path_of_the_listing {
            let excluded = "/p/{post_id}/edit";
            to keep_the_listing { equal(vec!["/p/{post_id}".to_owned()]) }
        }
        when the_listing_has_the_name_of_the_parameter_as_the_route_writes_it {
            let form = Form::Param("post_id");
            when it_names_the_route_as_leptos_writes_it {
                let excluded = "/p/:post_id";
                to keep_the_listing { equal(vec!["/p/{post_id}".to_owned()]) }
            }
        }
        when the_route_ends_with_a_wildcard {
            let form = Form::FilesWildcard;
            when it_names_the_path_of_the_listing {
                let excluded = "/files/{rest}*";
                to drop_the_listing { equal(Vec::<String>::new()) }
            }
            when it_names_the_path_before_the_wildcard {
                let excluded = "/files";
                to keep_the_listing { equal(vec!["/files/{rest}*".to_owned()]) }
            }
            when it_names_the_route_as_leptos_writes_it {
                let excluded = "/files/*rest";
                to keep_the_listing { equal(vec!["/files/{rest}*".to_owned()]) }
            }
        }
    }

    expect(refused_forms(&forms)) as the_listings_of_routes_whose_names_ntex_router_does_not_read {
        let forms = names().into_iter().map(Form::Param).collect::<Vec<_>>();

        to have_paths_that_ntex_router_reads { equal(Vec::<String>::new()) }

        when the_routes_are_wildcards {
            let forms = names().into_iter().map(Form::Wildcard).collect::<Vec<_>>();
            to have_paths_that_ntex_router_reads { equal(Vec::<String>::new()) }
        }
        when the_routes_have_two_segments_that_would_be_named_alike {
            let forms = pairs();
            to have_paths_that_ntex_router_reads { equal(Vec::<String>::new()) }
        }
    }

    expect(mismatches(forms)) as the_urls_that_the_listings_of_a_route_serve {
        let forms = names().into_iter().map(Form::Param).collect::<Vec<_>>();

        to are_the_urls_that_the_leptos_router_matches_for_a_parameter { equal(Vec::<String>::new()) }

        when the_route_is_a_wildcard_after_a_static_segment {
            let forms = names().into_iter().map(Form::Wildcard).collect::<Vec<_>>();
            to are_the_urls_that_the_leptos_router_matches { equal(Vec::<String>::new()) }
        }
        when the_route_is_a_static_segment {
            let forms = texts().into_iter().map(Form::Static).collect::<Vec<_>>();
            to are_the_urls_that_the_leptos_router_matches { equal(Vec::<String>::new()) }
        }
        when the_route_is_a_static_segment_with_percent_encoded_octets {
            let forms = ENCODED_TEXTS.map(Form::Static).to_vec();
            to are_the_urls_that_the_leptos_router_matches { equal(Vec::<String>::new()) }
        }
        when the_route_is_a_static_segment_with_an_encoded_percent_sign_before_the_hex_digits_of_an_octet_beyond_ascii {
            let forms = encoded_percent_texts().into_iter().map(Form::Static).collect::<Vec<_>>();
            to are_the_urls_that_the_leptos_router_matches { equal(Vec::<String>::new()) }
        }
        when the_route_is_a_wildcard_before_another_segment {
            let forms = After::ALL.map(|after| Form::WildcardBefore(after, Nesting::OneRoute)).to_vec();
            to are_the_urls_that_the_leptos_router_matches { equal(Vec::<String>::new()) }
        }
        when the_route_is_a_child_of_a_route_that_ends_with_a_wildcard {
            let forms = After::ALL.map(|after| Form::WildcardBefore(after, Nesting::ParentAndChild)).to_vec();
            to are_the_urls_that_the_leptos_router_matches { equal(Vec::<String>::new()) }
        }
        when the_route_is_a_wildcard_at_the_root {
            let forms = vec![Form::RootWildcard];
            to are_the_urls_that_the_leptos_router_matches { equal(Vec::<String>::new()) }
        }
        when the_route_has_two_segments_that_would_be_named_alike {
            let forms = pairs();
            to are_the_urls_that_the_leptos_router_matches { equal(Vec::<String>::new()) }
        }
        when the_route_is_a_child_of_a_route_whose_path_ends_with_a_slash {
            let forms = Child::ALL.map(|child| Form::UnderASlash(child, Parents::One)).to_vec();
            to are_the_urls_that_the_leptos_router_matches { equal(Vec::<String>::new()) }
            when that_route_is_a_child_of_another_whose_path_ends_with_a_slash {
                let forms = Child::ALL.map(|child| Form::UnderASlash(child, Parents::Two)).to_vec();
                to are_the_urls_that_the_leptos_router_matches { equal(Vec::<String>::new()) }
            }
        }
    }
}

lets_expect! {
    expect(walked_unlike(cases)) as the_routes_of_static_texts_that_the_walk_serves {
        let cases = static_texts(TextClass::AsciiCharacter);

        to are_those_of_ascii_characters_that_the_canonical_spelling_writes_as_they_are {
            equal(Vec::<String>::new())
        }

        when the_text_holds_an_ascii_octet_as_a_triple_with_uppercase_hex_digits {
            let cases = static_texts(TextClass::UppercaseAsciiTriple);
            to are_those_of_octets_that_the_canonical_spelling_does_not_write_as_they_are {
                equal(Vec::<String>::new())
            }
        }
        when the_text_holds_an_ascii_octet_as_a_triple_with_lowercase_hex_digits {
            let cases = static_texts(TextClass::LowercaseAsciiTriple);
            to are_none { equal(Vec::<String>::new()) }
        }
        when the_text_holds_an_octet_beyond_ascii_alone {
            let cases = static_texts(TextClass::OctetBeyondAscii);
            to are_none { equal(Vec::<String>::new()) }
        }
        when the_text_holds_a_character_beyond_ascii_as_it_is {
            let cases = static_texts(TextClass::CharacterBeyondAscii);
            to are_none { equal(Vec::<String>::new()) }
        }
        when the_text_holds_a_character_beyond_ascii_as_triples_with_uppercase_hex_digits {
            let cases = static_texts(TextClass::UppercaseTriplesOfACharacter);
            to are_all_of_them { equal(Vec::<String>::new()) }
        }
        when the_text_holds_a_character_beyond_ascii_as_triples_with_lowercase_hex_digits {
            let cases = static_texts(TextClass::LowercaseTriplesOfACharacter);
            to are_none { equal(Vec::<String>::new()) }
        }
        when the_text_holds_a_percent_sign_that_two_hex_digits_do_not_follow {
            let cases = static_texts(TextClass::PercentWithoutTwoHexDigits);
            to are_those_in_the_canonical_spelling { equal(Vec::<String>::new()) }
        }
        when the_text_has_other_forms {
            let cases = other_static_texts();
            to are_those_in_the_canonical_spelling { equal(Vec::<String>::new()) }
        }
    }
}

/// The order of the listings of [`Form::PrefixAndWildcard`] given to
/// `LeptosRoutes`.
#[derive(Clone, Copy, Debug)]
enum Order {
    AsListed,
    Reversed,
}

/// What the answer to `POST /files` of the listings of
/// [`Form::PrefixAndWildcard`] in `order` shows of who answered, and its
/// body, where the listing of the wildcard also lists `POST` and the
/// listing of `/files` lists `GET` alone.
async fn post_to_the_prefix_of_the_pair(order: Order) -> (Answered, Body) {
    let mut listings = crate::generate_route_list(app(Form::PrefixAndWildcard));
    for listing in &mut listings {
        if listing.path().ends_with('*') {
            listing.methods.push(Listed::Post);
        }
    }
    if let Order::Reversed = order {
        listings.reverse();
    }
    let app =
        test::init_service(App::new().leptos_routes(listings, app(Form::PrefixAndWildcard))).await;
    let request = test::TestRequest::with_uri("/files")
        .method(Method::POST)
        .to_request();
    answer_of(test::call_service(&app, request).await).await
}

/// Where the application registers its route at `/files`, relative to the
/// routes of `LeptosRoutes`.
#[derive(Clone, Copy, Debug)]
enum Own {
    Before,
    After,
}

/// What answered a request.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Answer {
    /// The page of the route of the wildcard.
    Page,
    /// The route that the application registers itself.
    OwnRoute,
    /// Neither, with its status and body.
    Other(u16, String),
}

/// What answers `method /files` with the listings of
/// [`Form::FilesWildcard`] and the exclusions `excluded`, and a route of the
/// application of every method at `/files` registered where `own` says.
async fn answer_at_the_prefix(
    own: Own,
    excluded: &'static [&'static str],
    method: Method,
) -> Answer {
    let excluded =
        (!excluded.is_empty()).then(|| excluded.iter().map(|path| (*path).to_owned()).collect());
    let listings = crate::generate_route_list_with_exclusions(app(Form::FilesWildcard), excluded);
    let own_route = || ntex::web::route().to(|| async { HttpResponse::Ok().body(OWN) });
    let app = match own {
        Own::Before => {
            test::init_service(
                // `LeptosRoutes` on an `App` takes no route registered
                // before it, so the routes go through the `ServiceConfig`.
                App::new().configure(|cfg| {
                    cfg.route("/files", own_route());
                    cfg.leptos_routes(listings, app(Form::FilesWildcard));
                }),
            )
            .await
        }
        Own::After => {
            test::init_service(
                App::new()
                    .leptos_routes(listings, app(Form::FilesWildcard))
                    .route("/files", own_route()),
            )
            .await
        }
    };
    let request = test::TestRequest::with_uri("/files")
        .method(method)
        .to_request();
    let response = test::call_service(&app, request).await;
    let status = response.status().as_u16();
    let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
    if body == OWN {
        Answer::OwnRoute
    } else if body.contains(PAGE) {
        Answer::Page
    } else {
        Answer::Other(status, body)
    }
}

/// What answers `GET /files/a/edit` with the listings of the route
/// `(StaticSegment("files"), WildcardSegment("rest"), StaticSegment("edit"))`
/// and a route of the application at that path registered after them.
async fn answer_after_a_wildcard_before_a_text() -> Answer {
    let form = Form::WildcardBefore(After::Text, Nesting::OneRoute);
    let listings = crate::generate_route_list(app(form));
    let app = test::init_service(App::new().leptos_routes(listings, app(form)).route(
        "/files/a/edit",
        ntex::web::get().to(|| async { HttpResponse::Ok().body(OWN) }),
    ))
    .await;
    let request = test::TestRequest::with_uri("/files/a/edit").to_request();
    let response = test::call_service(&app, request).await;
    let status = response.status().as_u16();
    let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
    if body == OWN {
        Answer::OwnRoute
    } else if body.contains(PAGE) {
        Answer::Page
    } else {
        Answer::Other(status, body)
    }
}

/// An answer at the prefix of a wildcard beside the file fallback.
#[derive(Debug, PartialEq)]
struct BesideTheFileFallback {
    /// The status of the answer.
    status: u16,
    /// The `Allow` field of the answer.
    allow: Option<String>,
    /// What answered.
    answer: Answer,
}

/// What answered `method /files` with the listings of
/// [`Form::FilesWildcard`], for `GET`, and the route of
/// `file_and_error_handler` at `/{tail}*` registered after them, in a site
/// whose root holds a file named `files` when `file` is set.
async fn answer_beside_the_file_fallback(method: Method, file: bool) -> BesideTheFileFallback {
    let root = crate::tests::support::root::TempRoot::new("route_patterns");
    if file {
        std::fs::write(root.join("files"), "FILE-OF-THE-SITE").unwrap();
    }
    let options = LeptosOptions::builder()
        .output_name("route_patterns")
        .site_root(root.to_string_lossy().into_owned())
        .build();
    let listings = crate::generate_route_list(app(Form::FilesWildcard));
    let app = test::init_service(
        App::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options))
            .leptos_routes(listings, app(Form::FilesWildcard))
            .route("/{tail}*", crate::file_and_error_handler(|_| "SHELL")),
    )
    .await;
    let request = test::TestRequest::with_uri("/files")
        .method(method)
        .to_request();
    let response = test::call_service(&app, request).await;
    let status = response.status().as_u16();
    let allow = crate::tests::support::http::field(response.headers(), header::ALLOW);
    let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
    let answer = if body.contains(PAGE) {
        Answer::Page
    } else {
        Answer::Other(status, body)
    };
    drop(root);
    BesideTheFileFallback {
        status,
        allow,
        answer,
    }
}

/// The body of an answer of [`answer_of`].
#[derive(Debug, PartialEq, Eq)]
enum Body {
    /// A body that renders [`PAGE`].
    Page,
    /// The empty body.
    Empty,
    /// Another body.
    Other(String),
}

/// What the answer of the listings of the app of `form`, which
/// `LeptosRoutes` registers alone, to `GET uri` shows of who answered, and
/// its body.
async fn listed_answer(form: Form, uri: &'static str) -> (Answered, Body) {
    let listings = crate::generate_route_list(app(form));
    let listed = test::init_service(App::new().leptos_routes(listings, app(form))).await;
    answer_of(test::call_service(&listed, test::TestRequest::with_uri(uri).to_request()).await)
        .await
}

/// What `response` shows of who answered, and its body.
async fn answer_of(response: HttpResponse) -> (Answered, Body) {
    let answered = Answered::of_fields(response.status().as_u16(), response.headers());
    let body = String::from_utf8_lossy(&test::read_body(response).await).into_owned();
    let body = if body.contains(PAGE) {
        Body::Page
    } else if body.is_empty() {
        Body::Empty
    } else {
        Body::Other(body)
    };
    (answered, body)
}

lets_expect! {
    expect(crate::tests::support::runtime::run(move || listed_answer(form, uri))) as the_answer_to_a_parameter_after_a_static_segment_with_an_encoded_percent_sign_before_hex_digits {
        let form = Form::Pair(Part::Text("m%25FE"), Part::Param("id"));
        let uri = "/p/m%25FE/v";

        to is_the_page { equal((Answered::without_fields(200), Body::Page)) }

        when the_parameter_is_written_as_ntex_router_reads_that_static_segment {
            let uri = "/p/m%25FE/m%FE";
            to is_the_page { equal((Answered::without_fields(200), Body::Page)) }
        }
        when the_static_segment_is_written_as_a_triple_that_is_not_utf8 {
            let uri = "/p/m%FE/v";
            to is_the_empty_404_of_ntex { equal((Answered::without_fields(404), Body::Empty)) }
        }
    }

    expect(crate::tests::support::runtime::run(move || listed_answer(form, uri))) as the_answer_to_a_wildcard_after_a_static_segment_with_an_encoded_percent_sign_before_hex_digits {
        let form = Form::WildcardAfter("m%25FE");
        let uri = "/m%25FE/x/y";

        to is_the_page { equal((Answered::without_fields(200), Body::Page)) }

        when a_segment_of_the_tail_is_written_as_ntex_router_reads_that_static_segment {
            let uri = "/m%25FE/x/m%FE";
            to is_the_empty_404_of_ntex { equal((Answered::without_fields(404), Body::Empty)) }
        }
    }

    expect(crate::tests::support::runtime::run(move || post_to_the_prefix_of_the_pair(order))) as a_post_to_the_prefix_of_a_wildcard_that_another_route_names {
        let order = Order::AsListed;

        to is_taken_by_no_listing { equal((Answered::without_fields(404), Body::Empty)) }

        when the_listings_are_in_the_other_order {
            let order = Order::Reversed;
            to is_taken_by_no_listing { equal((Answered::without_fields(404), Body::Empty)) }
        }
    }

    expect(crate::tests::support::runtime::run(move || answer_at_the_prefix(own, excluded, method))) as the_answer_at_the_prefix_of_a_wildcard_beside_a_route_of_the_application {
        let own = Own::Before;
        let excluded: &'static [&'static str] = &[];
        let method = Method::GET;

        to is_the_route_of_the_application { equal(Answer::OwnRoute) }

        when the_request_is_a_post {
            let method = Method::POST;
            to is_the_route_of_the_application { equal(Answer::OwnRoute) }
        }
        when the_prefix_is_excluded {
            let excluded: &'static [&'static str] = &["/files"];
            to is_the_route_of_the_application { equal(Answer::OwnRoute) }
            when the_request_is_a_post {
                let method = Method::POST;
                to is_the_route_of_the_application { equal(Answer::OwnRoute) }
            }
        }
        when the_application_registers_its_route_after_the_listings {
            let own = Own::After;
            to is_the_page_of_the_wildcard { equal(Answer::Page) }
            when the_request_is_a_post {
                let method = Method::POST;
                to is_the_route_of_the_application { equal(Answer::OwnRoute) }
            }
            when the_prefix_is_excluded {
                let excluded: &'static [&'static str] = &["/files"];
                to is_the_route_of_the_application { equal(Answer::OwnRoute) }
                when the_request_is_a_post {
                    let method = Method::POST;
                    to is_the_route_of_the_application { equal(Answer::OwnRoute) }
                }
            }
        }
    }

    expect(crate::tests::support::runtime::run(answer_after_a_wildcard_before_a_text)) as the_answer_at_a_path_of_the_application_that_a_wildcard_before_a_text_spans {
        to is_the_route_of_the_application { equal(Answer::OwnRoute) }
    }

    expect(crate::tests::support::runtime::run(move || answer_beside_the_file_fallback(method, file))) as the_answer_at_the_prefix_of_a_wildcard_beside_the_file_fallback {
        let method = Method::GET;
        let file = false;

        to is_the_page_of_the_wildcard { equal(BesideTheFileFallback { status: 200, allow: None, answer: Answer::Page }) }

        when the_site_holds_a_file_at_that_path {
            let file = true;
            to is_the_page_of_the_wildcard { equal(BesideTheFileFallback { status: 200, allow: None, answer: Answer::Page }) }
        }
        when the_request_is_a_post {
            let method = Method::POST;
            to is_a_405_that_allows_the_methods_of_the_wildcard {
                equal(BesideTheFileFallback { status: 405, allow: Some("GET, HEAD".to_owned()), answer: Answer::Other(405, String::new()) })
            }
        }
    }
}
