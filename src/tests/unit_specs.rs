use super::*;
use lets_expect::lets_expect;
use ntex::http::{StatusCode, header};
use ntex::web::test;
use support::collection::contain_exactly;

// Builder fields are independent axes; each context overrides one field.
fn configured_limits(
    payload: Option<usize>,
    buffer: Option<usize>,
    protocol: Option<&'static str>,
) -> crate::LeptosServerFnConfig {
    let mut config = crate::LeptosServerFnConfig::new();
    if let Some(limit) = payload {
        config = config.with_payload_limit(limit);
    }
    if let Some(limit) = buffer {
        config = config.with_ws_channel_buffer(limit);
    }
    if let Some(protocol) = protocol {
        config = config.with_ws_subprotocol(protocol);
    }
    config
}

lets_expect! {
    expect(configured_limits(payload, buffer, protocol)) as independent_config_fields {
        let payload = None;
        let buffer = None;
        let protocol = None;
        to preserves_every_independent_field {
            have(payload_limit) equal(crate::DEFAULT_PAYLOAD_LIMIT),
            have(ws_channel_buffer) equal(crate::DEFAULT_WS_CHANNEL_BUFFER),
            have(ws_subprotocol) equal(None),
        }
        when the_subprotocol_is_overridden {
            let protocol = Some("graphql-ws");
            to preserves_every_independent_field {
                have(payload_limit) equal(crate::DEFAULT_PAYLOAD_LIMIT),
                have(ws_channel_buffer) equal(crate::DEFAULT_WS_CHANNEL_BUFFER),
                have(ws_subprotocol) equal(Some("graphql-ws")),
            }
        }
        when the_channel_buffer_is_overridden {
            let buffer = Some(32);
            to preserves_every_independent_field {
                have(payload_limit) equal(crate::DEFAULT_PAYLOAD_LIMIT),
                have(ws_channel_buffer) equal(32),
                have(ws_subprotocol) equal(None),
            }
            when the_subprotocol_is_overridden {
                let protocol = Some("graphql-ws");
                to preserves_every_independent_field {
                    have(payload_limit) equal(crate::DEFAULT_PAYLOAD_LIMIT),
                    have(ws_channel_buffer) equal(32),
                    have(ws_subprotocol) equal(Some("graphql-ws")),
                }
            }
        }
        when the_payload_limit_is_overridden {
            let payload = Some(4096);
            to preserves_every_independent_field {
                have(payload_limit) equal(4096),
                have(ws_channel_buffer) equal(crate::DEFAULT_WS_CHANNEL_BUFFER),
                have(ws_subprotocol) equal(None),
            }
            when the_subprotocol_is_overridden {
                let protocol = Some("graphql-ws");
                to preserves_every_independent_field {
                    have(payload_limit) equal(4096),
                    have(ws_channel_buffer) equal(crate::DEFAULT_WS_CHANNEL_BUFFER),
                    have(ws_subprotocol) equal(Some("graphql-ws")),
                }
            }
            when the_channel_buffer_is_overridden {
                let buffer = Some(32);
                to preserves_every_independent_field {
                    have(payload_limit) equal(4096),
                    have(ws_channel_buffer) equal(32),
                    have(ws_subprotocol) equal(None),
                }
                when the_subprotocol_is_overridden {
                    let protocol = Some("graphql-ws");
                    to preserves_every_independent_field {
                        have(payload_limit) equal(4096),
                        have(ws_channel_buffer) equal(32),
                        have(ws_subprotocol) equal(Some("graphql-ws")),
                    }
                }
            }
        }
    }
    expect(crate::LeptosServerFnConfig::default()) as default_config {
        to agrees_with_new {
            have(payload_limit) equal(crate::LeptosServerFnConfig::new().payload_limit),
            have(ws_channel_buffer) equal(crate::LeptosServerFnConfig::new().ws_channel_buffer),
            have(ws_subprotocol) equal(crate::LeptosServerFnConfig::new().ws_subprotocol),
        }
    }
}

lets_expect! {
    expect(crate::config::ws_channel_capacity(configured)) as the_capacity_of_a_websocket_channel {
        let configured = 2048;
        to is_the_configured_buffer { equal(2048) }
        when the_configured_buffer_is_zero {
            let configured = 0;
            to is_the_configured_buffer { equal(0) }
        }
        when the_configured_buffer_is_one_less_than_the_largest_that_a_futures_channel_accepts {
            let configured = (usize::MAX >> 2) - 2;
            to is_the_configured_buffer { equal((usize::MAX >> 2) - 2) }
        }
        when the_configured_buffer_is_the_largest_that_a_futures_channel_accepts {
            let configured = (usize::MAX >> 2) - 1;
            to is_the_configured_buffer { equal((usize::MAX >> 2) - 1) }
        }
        when the_configured_buffer_is_one_more_than_a_futures_channel_accepts {
            let configured = usize::MAX >> 2;
            to is_the_largest_buffer_that_a_futures_channel_accepts { equal((usize::MAX >> 2) - 1) }
        }
        when the_configured_buffer_is_the_largest_usize {
            let configured = usize::MAX;
            to is_the_largest_buffer_that_a_futures_channel_accepts { equal((usize::MAX >> 2) - 1) }
        }
    }
}

lets_expect! {
    expect(futures::channel::mpsc::channel::<()>(buffer)) as a_futures_channel {
        when its_buffer_is_the_largest_that_a_websocket_channel_is_given {
            let buffer = (usize::MAX >> 2) - 1;
            to not_panic
        }
        when its_buffer_is_one_more {
            let buffer = usize::MAX >> 2;
            to panic
        }
    }
}

// ----- content_length_exceeds preflight: boundary spec --------------
// The 413 preflight that rejects an oversize body declared up-front via
// `Content-Length`, WITHOUT reading it. The boundary is the crux: a body
// of *exactly* `limit` bytes does NOT "exceed" the limit (the predicate
// is strict `>`), so the preflight must let it through — only `limit + 1`
// and above are rejected. A MISSING header is not a size declaration, so the
// preflight stays out of the way (false); a PRESENT but malformed declaration
// (non-numeric, or a number beyond `usize`) is a pathological/oversize claim
// and is rejected up-front (true).
fn content_length_preflight(content_length: Option<&str>, limit: usize) -> bool {
    let mut req = test::TestRequest::default();
    if let Some(value) = content_length {
        req = req.header(header::CONTENT_LENGTH, value);
    }
    crate::config::content_length_exceeds(&req.to_http_request(), limit)
}

lets_expect! {
    expect(content_length_preflight(content_length, limit)) as the_preflight {
        let limit = 1024usize;
        let content_length: Option<&str> = Some("2048");

        to rejects_an_oversize_declaration { be_true }

        when the_declared_length_is_below_the_limit {
            let content_length = Some("1023");
            to allows_the_body { be_false }
        }

        when the_declared_length_is_exactly_the_limit {
            let content_length = Some("1024");
            to allows_the_body { be_false }
        }

        when the_declared_length_is_one_byte_over_the_limit {
            let content_length = Some("1025");
            to rejects_the_body { be_true }
        }

        when no_content_length_is_declared {
            let content_length: Option<&str> = None;
            to stays_out_of_the_way { be_false }
        }

        when the_content_length_is_not_a_number {
            let content_length = Some("not-a-number");
            to rejects_the_malformed_declaration { be_true }
        }

        when the_declared_length_overflows_usize {
            // A value beyond `usize::MAX` cannot parse, so it must be rejected
            // as a malformed oversize claim rather than slipping past as "no
            // declaration".
            let content_length = Some("99999999999999999999999999");
            to rejects_the_overflowing_declaration { be_true }
        }
    }
}

// ----- initial_payload_capacity: eager-allocation clamp -------------
// The up-front buffer reservation derived from a client-declared
// `Content-Length`. Axes: declaration present/absent; declared vs `limit`
// (an over-limit declaration reserves NOTHING — it is rejected later
// anyway, so pre-sizing for it would only serve an attacker; boundary at
// exactly-limit and one-over); declared vs the 64 KiB cap (a plausible
// declaration passes through below the cap and clamps at/above it —
// boundary at exactly-cap and one-over). The default `limit` sits ABOVE
// the cap so both axes stay observable; the exactly-the-limit leaf drops
// `limit` below the cap to show the declaration passing through unclamped.
lets_expect! {
    expect(crate::config::initial_payload_capacity(content_length, limit)) as the_initial_capacity {
        let limit = 8 * 1024 * 1024usize;
        let content_length: Option<usize> = Some(1024);

        to reserves_the_declared_size { equal(1024usize) }

        when no_content_length_is_declared {
            let content_length: Option<usize> = None;
            to reserves_nothing { equal(0usize) }
        }

        when the_declaration_is_one_byte_over_the_limit {
            let content_length = Some(limit + 1);
            to reserves_nothing { equal(0usize) }
        }

        when the_declaration_is_exactly_the_limit_and_below_the_cap {
            let limit = 4096usize;
            let content_length = Some(4096);
            to reserves_the_declared_size { equal(4096usize) }
        }

        when the_declaration_is_exactly_the_cap {
            let content_length = Some(crate::config::INITIAL_PAYLOAD_CAPACITY_CAP);
            to reserves_the_full_cap {
                equal(crate::config::INITIAL_PAYLOAD_CAPACITY_CAP)
            }
        }

        when the_declaration_is_one_byte_over_the_cap {
            let content_length = Some(crate::config::INITIAL_PAYLOAD_CAPACITY_CAP + 1);
            to clamps_to_the_cap {
                equal(crate::config::INITIAL_PAYLOAD_CAPACITY_CAP)
            }
        }

        when the_declaration_is_far_over_the_cap {
            let content_length = Some(1024 * 1024);
            to clamps_to_the_cap {
                equal(crate::config::INITIAL_PAYLOAD_CAPACITY_CAP)
            }
        }
    }
}

// ----- DEFAULT_PAYLOAD_LIMIT: pins the documented 2 MiB default ------
// Matches ntex's own `PayloadConfig` default. A regression in the
// constant expression (e.g. a dropped factor) changes the limit silently.
lets_expect! {
    expect(crate::DEFAULT_PAYLOAD_LIMIT) as the_default_payload_limit {
        to is_two_mebibytes { equal(2 * 1024 * 1024) }
    }
}

// ----- ResponseParts::insert_header: overwrite semantics ------------
// `insert_header` must REPLACE any previous value for the same key
// (unlike `append_header`). A no-op regression drops the header entirely.
fn response_parts_header_values(inserts: &[&str]) -> Vec<String> {
    let name = header::HeaderName::from_static("x-test");
    let mut parts = crate::ResponseParts::default();
    for value in inserts {
        parts.insert_header(name.clone(), header::HeaderValue::from_str(value).unwrap());
    }
    parts
        .headers
        .get_all(&name)
        .filter_map(|value| value.to_str().ok())
        .map(str::to_string)
        .collect()
}

lets_expect! {
    expect(response_parts_header_values(inserts)) as response_parts_headers {
        let inserts: &[&str] = &["first"];

        to records_the_inserted_header { equal(vec!["first".to_string()]) }

        when the_same_key_is_inserted_twice {
            let inserts: &[&str] = &["first", "second"];
            to keeps_only_the_latest_value { equal(vec!["second".to_string()]) }
        }
    }
}

// ----- ResponseOptions::overwrite: wholesale replacement ------------
// `overwrite` swaps the entire inner `ResponseParts`, so BOTH halves of the
// contract are pinned: a previously set status is replaced by the incoming one
// (including back to `None`), AND a previously set header is dropped, leaving
// only the replacement's headers — a `*writable = parts` regression that kept
// or merged stale headers would otherwise pass the status-only leaves.
fn status_after_overwrite(replacement: Option<StatusCode>) -> Option<StatusCode> {
    let options = crate::ResponseOptions::default();
    options.set_status(StatusCode::OK);
    options.overwrite(crate::ResponseParts {
        status: replacement,
        ..Default::default()
    });
    options.0.read().unwrap().status
}

// (old header present?, new header present?) after a wholesale overwrite.
fn headers_after_overwrite() -> (bool, bool) {
    let options = crate::ResponseOptions::default();
    options.insert_header(
        header::HeaderName::from_static("x-old"),
        header::HeaderValue::from_static("1"),
    );
    let mut replacement = crate::ResponseParts::default();
    replacement.insert_header(
        header::HeaderName::from_static("x-new"),
        header::HeaderValue::from_static("2"),
    );
    options.overwrite(replacement);
    let parts = options.0.read().unwrap();
    (
        parts.headers.contains_key("x-old"),
        parts.headers.contains_key("x-new"),
    )
}

lets_expect! {
    expect(status_after_overwrite(replacement)) as overwriting_response_parts {
        let replacement: Option<StatusCode> = Some(StatusCode::IM_A_TEAPOT);

        to replaces_the_previously_set_status { equal(Some(StatusCode::IM_A_TEAPOT)) }

        when the_replacement_carries_no_status {
            let replacement: Option<StatusCode> = None;
            to clears_the_previously_set_status { equal(None) }
        }
    }
}

lets_expect! {
    expect(headers_after_overwrite()) as overwriting_response_parts_headers {
        to drops_old_headers_and_keeps_only_the_replacement {
            equal((false, true))
        }
    }
}

// ----- ResponseOptions::insert_header / append_header -----------------
// `ResponseOptions` is the `Arc<RwLock<ResponseParts>>` wrapper actually
// injected as context and used by app/component/server-fn code, so its own
// `insert_header`/`append_header` need a direct spec independent of the
// inner `ResponseParts` methods they delegate to: `insert_header` must
// REPLACE any previous value for the same key, while `append_header` must
// APPEND, keeping both (the multi-value guarantee repeated `Set-Cookie`
// calls rely on). A `append_header` regression that called `.insert(...)`
// instead of `.headers.append(...)` would silently drop the earlier value.
fn response_options_header_values(
    second_call: fn(&crate::ResponseOptions, header::HeaderName, header::HeaderValue),
) -> Vec<String> {
    let name = header::HeaderName::from_static("x-test");
    let options = crate::ResponseOptions::default();
    options.insert_header(name.clone(), header::HeaderValue::from_static("first"));
    second_call(
        &options,
        name.clone(),
        header::HeaderValue::from_static("second"),
    );
    options
        .0
        .read()
        .unwrap()
        .headers
        .get_all(&name)
        .filter_map(|value| value.to_str().ok())
        .map(str::to_string)
        .collect()
}

lets_expect! {
    expect(response_options_header_values(second_call)) as the_response_options_header_values {
        let second_call: fn(&crate::ResponseOptions, header::HeaderName, header::HeaderValue) =
            crate::ResponseOptions::insert_header;

        to keeps_only_the_latest_value_when_inserted_twice {
            equal(vec!["second".to_string()])
        }

        when the_same_key_is_appended_instead {
            let second_call: fn(&crate::ResponseOptions, header::HeaderName, header::HeaderValue) =
                crate::ResponseOptions::append_header;
            to keeps_both_values_in_insertion_order {
                equal(vec!["first".to_string(), "second".to_string()])
            }
        }
    }
}

// ----- render::ntex_method: exhaustive leptos→ntex method map -------
// Every `leptos_router::Method` variant maps to its ntex counterpart;
// a collapse to `Method::default()` (GET) would misroute POST/PUT/etc.
lets_expect! {
    expect(crate::render::ntex_method(method)) as the_mapped_ntex_method {
        let method = leptos_router::Method::Get;

        to maps_get { equal(ntex::http::Method::GET) }

        when the_method_is_post {
            let method = leptos_router::Method::Post;
            to maps_post { equal(ntex::http::Method::POST) }
        }

        when the_method_is_put {
            let method = leptos_router::Method::Put;
            to maps_put { equal(ntex::http::Method::PUT) }
        }

        when the_method_is_delete {
            let method = leptos_router::Method::Delete;
            to maps_delete { equal(ntex::http::Method::DELETE) }
        }

        when the_method_is_patch {
            let method = leptos_router::Method::Patch;
            to maps_patch { equal(ntex::http::Method::PATCH) }
        }
    }
}

// ----- NtexRouteListing getters: mode() and methods() ---------------
// The getters must report the values the listing was built with, not the
// type defaults (a collapse to `SsrMode::default()` / `[Method::Get]`
// would silently re-mode and re-method every route).
// Two distinct methods, so `methods()` must report BOTH in order — a single
// method could not catch a `.take(1)` / drop-after-first / reorder regression.
fn listing_with_mode(mode: leptos_router::SsrMode) -> crate::NtexRouteListing {
    crate::NtexRouteListing::new(
        "/sample".to_string(),
        mode,
        [leptos_router::Method::Post],
        Vec::new(),
    )
}

lets_expect! {
    expect(listing_with_mode(mode).mode()) as the_listing_mode {
        let mode = leptos_router::SsrMode::Async;

        to reports_the_configured_mode { equal(leptos_router::SsrMode::Async) }

        // A SECOND, different mode pins that the getter ECHOES the stored
        // value, not a fixed non-default one (a `mode()` hardcoded to `Async`
        // would pass the first leaf alone).
        when the_listing_was_built_in_order {
            let mode = leptos_router::SsrMode::InOrder;
            to echoes_that_mode { equal(leptos_router::SsrMode::InOrder) }
        }

        // The type's own `#[default]` variant, pinned precisely because it IS
        // the default: a `mode()` rewrite that collapses any other variant
        // onto `SsrMode::default()` would otherwise still pass this leaf.
        when the_listing_was_built_out_of_order {
            let mode = leptos_router::SsrMode::OutOfOrder;
            to echoes_that_mode { equal(leptos_router::SsrMode::OutOfOrder) }
        }

        // No other leaf here builds a `PartiallyBlocked` listing.
        when the_listing_was_built_partially_blocked {
            let mode = leptos_router::SsrMode::PartiallyBlocked;
            to echoes_that_mode { equal(leptos_router::SsrMode::PartiallyBlocked) }
        }

        // The `Static(StaticRoute)` payload variant: a getter that clones the
        // wrong inner value (or re-defaults the payload) would still satisfy
        // `matches!(mode, SsrMode::Static(_))` checks elsewhere in the crate,
        // but only an exact-value check like this one catches it.
        when the_listing_was_built_static {
            let static_route = leptos_router::static_routes::StaticRoute::new()
                .prerender_params(|| async { Default::default() })
                .regenerate(|_| futures::stream::pending());
            let mode = leptos_router::SsrMode::Static(static_route.clone());
            to preserves_the_configured_callbacks {
                equal(leptos_router::SsrMode::Static(static_route))
            }
        }
    }
}

lets_expect! {
    expect(crate::NtexRouteListing::new(
        "/methods".to_string(), leptos_router::SsrMode::Async, methods, Vec::new(),
    ).methods().collect::<Vec<_>>()) as listing_method_cardinality {
        let methods = vec![leptos_router::Method::Get, leptos_router::Method::Post];
        to preserves_every_method_in_order {
            equal(vec![leptos_router::Method::Get, leptos_router::Method::Post])
        }
        when one_method_is_configured {
            let methods = vec![leptos_router::Method::Post];
            to preserves_the_single_method { equal(vec![leptos_router::Method::Post]) }
        }
        when no_methods_are_configured {
            let methods = Vec::<leptos_router::Method>::new();
            to does_not_invent_a_get_method { equal(Vec::<leptos_router::Method>::new()) }
        }
    }
}

// ----- generate_route_list exclusion + path rendering ---------------
// Two behaviours in one spec over the public route-list API:
//   * every produced path carries its leading slash (the `to_ntex_path`
//     segment-separator logic), and
//   * an excluded path is dropped from the *active* listings (the
//     `retain(!excluded)` filter).
// `StaticApp` registers exactly `/` and `/about`.
fn active_paths_after_excluding(excluded: &[&str]) -> Vec<String> {
    let excluded = if excluded.is_empty() {
        None
    } else {
        Some(excluded.iter().map(|s| s.to_string()).collect())
    };
    crate::generate_route_list_with_exclusions(StaticApp, excluded)
        .into_iter()
        .filter(|listing| !listing.exclude)
        .map(|listing| listing.path().to_string())
        .collect()
}

lets_expect! {
    expect(active_paths_after_excluding(excluded)) as the_active_route_paths {
        let excluded: &[&str] = &[];

        to lists_every_route_with_a_leading_slash {
            contain_exactly(&["/", "/about"])
        }

        when a_route_is_excluded {
            let excluded: &[&str] = &["/about"];
            to drops_the_excluded_route_from_the_active_set {
                contain_exactly(&["/"])
            }
        }
    }
}

// ----- empty-route-tree exclusion ------------------------------------
// The synthetic-fallback branch: when the app declares no routes,
// `generate_route_list*` injects a single GET `/` so the shell still
// renders. Excluding `/` must drop that synthetic listing from the ACTIVE
// set exactly like a real route — otherwise a custom root handler is
// shadowed by Leptos's GET `/`. `EmptyApp` declares no `<Router>`, so
// `RouteList::generate` yields nothing and the synthetic branch runs.
// The default leaf (count == 1) is load-bearing: it proves the synthetic
// `/` is actually produced, so the exclusion leaf cannot pass vacuously.
fn active_root_listings_from_empty_tree(excluded: &[&str]) -> usize {
    let excluded = if excluded.is_empty() {
        None
    } else {
        Some(excluded.iter().map(|s| s.to_string()).collect())
    };
    crate::generate_route_list_with_exclusions(EmptyApp, excluded)
        .into_iter()
        .filter(|listing| !listing.exclude && listing.path() == "/")
        .count()
}

lets_expect! {
    expect(active_root_listings_from_empty_tree(excluded)) as the_synthetic_root_listing {
        let excluded: &[&str] = &[];

        to is_active_when_nothing_is_excluded { equal(1) }

        when the_root_is_excluded {
            let excluded: &[&str] = &["/"];
            to is_dropped_from_the_active_set { equal(0) }
        }
    }
}

// ----- to_ntex_path segment kinds ------------------------------------
// Characteristic axis: the `PathSegment` variant of each route segment,
// carried by the `SegmentKind` enum below — one `when`-context per kind.
//   * `Static` — pinned by the `/about` (single segment) and `/outer/inner`
//     (multi-segment separators) specs elsewhere in this file.
//   * `Param`, `Splat`, `OptionalParam` — each its own context here.
//   * `Unit` — pruned: contributes no path text and is not constructible as
//     a distinct route through `path!`.
// The load-bearing state is `Splat`: ntex tail syntax is `{name}*`; the
// actix-style `{name:.*}` is a single-segment regex in ntex-router, so
// nested URLs under the splat silently fell through to the fallback.
// `OptionalParam` is rewritten by `expand_optionals()` into two listings
// (with and without the optional segment) BEFORE `to_ntex_path` runs.
enum SegmentKind {
    Param,
    Splat,
    OptionalParam,
}

fn segment_kind_route_paths(kind: SegmentKind) -> Vec<String> {
    let listings = match kind {
        SegmentKind::Param => crate::generate_route_list(ParamRouteApp),
        SegmentKind::Splat => crate::generate_route_list(SplatRouteApp),
        SegmentKind::OptionalParam => crate::generate_route_list(OptionalParamRouteApp),
    };
    listings.into_iter().map(|r| r.path().to_string()).collect()
}

lets_expect! {
    expect(segment_kind_route_paths(kind)) as the_segment_kind_route_paths {
        let kind = SegmentKind::Param;

        to renders_a_param_as_a_brace_segment { contain_exactly(&["/users/{id}"]) }

        when the_segment_is_a_splat {
            let kind = SegmentKind::Splat;
            to renders_a_splat_as_an_ntex_tail_match {
                contain_exactly(&["/files/{any}*"])
            }
        }

        when the_segment_is_an_optional_param {
            let kind = SegmentKind::OptionalParam;
            to expands_into_a_listing_with_and_without_the_segment {
                contain_exactly(&["/users", "/users/{id}"])
            }
        }
    }
}

// A multi-segment route path keeps a `/` separator BETWEEN segments.
// Multi-segment paths arrive as separate `Static` segments WITHOUT
// leading slashes (a lone `/about` is stored whole, but `/outer/inner`
// splits), so the separator-insertion in `to_ntex_path` is load-bearing:
// dropping the `!raw.is_empty()` or `!raw.starts_with('/')` guard
// collapses `/outer/inner` into `outerinner`.
lets_expect! {
    expect(crate::generate_route_list(NestedApp).into_iter().map(|route| route.path().to_string()).collect::<Vec<_>>()) as nested_route_paths {
        to separates_parent_and_child_segments { equal(vec!["/outer/inner".to_string()]) }
    }
}

/// A `200` response with `Content-Type: text/plain`, built by
/// `TryRes::try_from_string` of `NtexServerResponse`.
fn server_fn_text_response() -> crate::NtexServerResponse {
    <crate::NtexServerResponse as server_fn::response::TryRes<ServerFnError>>::try_from_string(
        "text/plain",
        String::new(),
    )
    .expect("a server function text response")
}

/// Status and `Location` of [`server_fn_text_response`] after
/// `Res::redirect(target)`.
fn after_redirect(target: &str) -> (StatusCode, Option<String>) {
    let mut response = server_fn_text_response();
    server_fn::response::Res::redirect(&mut response, target);
    let response = response.take();
    let location = response
        .headers()
        .get(header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    (response.status(), location)
}

/// `Content-Type` of [`server_fn_text_response`] after
/// `Res::content_type(value)`.
fn after_content_type(value: &str) -> Option<String> {
    let mut response = server_fn_text_response();
    server_fn::response::Res::content_type(&mut response, value);
    response
        .take()
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

// The refused contexts hold values that `HeaderValue::from_str` refuses: a
// line break, a NUL and a DEL.
lets_expect! {
    expect(after_redirect(target)) as the_server_function_redirect {
        let target = "/next";
        to sets_found_and_the_location { equal((StatusCode::FOUND, Some("/next".to_owned()))) }

        when the_target_is_an_absolute_url {
            let target = "https://example.com/next?page=2";
            to sets_found_and_the_location {
                equal((StatusCode::FOUND, Some("https://example.com/next?page=2".to_owned())))
            }
        }

        when the_target_carries_a_line_break {
            let target = "/next\r\nx-injected: 1";
            to keeps_the_ok_status_without_a_location { equal((StatusCode::OK, None)) }
        }

        when the_target_carries_a_nul {
            let target = "/next\0";
            to keeps_the_ok_status_without_a_location { equal((StatusCode::OK, None)) }
        }

        when the_target_carries_a_delete {
            let target = "/next\u{7f}";
            to keeps_the_ok_status_without_a_location { equal((StatusCode::OK, None)) }
        }
    }

    expect(after_content_type(value)) as the_server_function_content_type {
        let value = "application/cbor";
        to replaces_the_content_type { equal(Some("application/cbor".to_owned())) }

        when the_value_carries_a_line_break {
            let value = "text/html\n";
            to keeps_the_previous_content_type { equal(Some("text/plain".to_owned())) }
        }

        when the_value_carries_a_nul {
            let value = "text/html\0";
            to keeps_the_previous_content_type { equal(Some("text/plain".to_owned())) }
        }

        when the_value_carries_a_delete {
            let value = "text/html\u{7f}";
            to keeps_the_previous_content_type { equal(Some("text/plain".to_owned())) }
        }
    }
}
