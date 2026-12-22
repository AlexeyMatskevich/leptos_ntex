//! The request that a static render observes.
#![allow(
    clippy::disallowed_types,
    reason = "this module builds the request of a static render"
)]

use crate::path::RoutePath;
use ntex::http::{Method, header};
use ntex::url::Url;
use ntex::web::{HttpRequest, test::TestRequest};

/// The `Host` header of the request that a static render observes.
const STATIC_RENDER_HOST: &str = "localhost:8080";

/// A route that [`Url::parse_target`] refuses, so no request can target it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct InvalidTarget;

/// The request that a static render of `route` observes: the method `GET`,
/// the target `route` as it is spelled, the header lines
/// `Host: localhost:8080` and `Accept: text/html` and no others, and no
/// scheme of its own, so ntex resolves the scheme `http`.
///
/// `route` is parsed first with [`Url::parse_target`], the parse that the
/// `TestRequest` of ntex 4.13.4 unwraps, and a route that it refuses is
/// refused as [`InvalidTarget`]. It refuses a route longer than 65535
/// bytes, and a route that begins with `//` longer than 65533 bytes, since
/// it keeps `/.` before such a target; it refuses no route for its
/// characters. The path of the request is `route`.
pub(crate) fn static_render_request(route: &RoutePath) -> Result<HttpRequest, InvalidTarget> {
    Url::parse_target(ntex::util::ByteString::from(route.as_str())).map_err(|_| InvalidTarget)?;
    Ok(TestRequest::with_uri(route.as_str())
        .method(Method::GET)
        .header(header::HOST, STATIC_RENDER_HOST)
        .header(header::ACCEPT, "text/html")
        .to_http_request())
}

#[cfg(test)]
#[path = "synthetic_specs.rs"]
mod specs;
