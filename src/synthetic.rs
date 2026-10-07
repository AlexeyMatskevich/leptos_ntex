//! The request that a static render observes.
#![allow(
    clippy::disallowed_types,
    reason = "this module builds the request of a static render"
)]

use crate::path::RoutePath;
use ntex::http::{Method, Uri, header, uri::InvalidUri};
use ntex::web::{HttpRequest, test::TestRequest};

/// The `Host` header of the request that a static render observes.
const STATIC_RENDER_HOST: &str = "localhost:8080";

/// A route that [`Uri`] does not parse, so no request can target it.
#[derive(Debug)]
pub(crate) struct InvalidTarget(InvalidUri);

impl std::fmt::Display for InvalidTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the route of a static page is not a URI: {}", self.0)
    }
}

impl std::error::Error for InvalidTarget {}

/// The request that a static render of `route` observes: the method `GET`,
/// the target `route` as it is spelled, the header lines
/// `Host: localhost:8080` and `Accept: text/html` and no others, and no
/// scheme of its own, so ntex resolves the scheme `http`.
///
/// `route` is parsed as a [`Uri`] first, and a route that does not parse, such
/// as one longer than [`Uri`] accepts, is refused as [`InvalidTarget`]: the
/// `TestRequest` of ntex 3.12.3 unwraps the parse of its target.
pub(crate) fn static_render_request(route: &RoutePath) -> Result<HttpRequest, InvalidTarget> {
    route.as_str().parse::<Uri>().map_err(InvalidTarget)?;
    Ok(TestRequest::with_uri(route.as_str())
        .method(Method::GET)
        .header(header::HOST, STATIC_RENDER_HOST)
        .header(header::ACCEPT, "text/html")
        .to_http_request())
}

#[cfg(test)]
#[path = "synthetic_specs.rs"]
mod specs;
