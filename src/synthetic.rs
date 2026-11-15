//! The request that a static render observes.
#![allow(
    clippy::disallowed_types,
    reason = "this module builds the request of a static render"
)]

use crate::path::RoutePath;
use ntex::http::{Method, header};
use ntex::url::{InvalidUrl, Url};
use ntex::web::{HttpRequest, test::TestRequest};

/// The `Host` header of the request that a static render observes.
const STATIC_RENDER_HOST: &str = "localhost:8080";

/// A route that [`Url::parse_target`] does not parse, so no request can
/// target it.
#[derive(Debug)]
pub(crate) struct InvalidTarget(InvalidUrl);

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
/// `route` is parsed with [`Url::parse_target`] first, and a route that does
/// not parse, such as one longer than it accepts, is refused as
/// [`InvalidTarget`]: the `TestRequest` of ntex 4.8.0 unwraps that parse of
/// its target.
pub(crate) fn static_render_request(route: &RoutePath) -> Result<HttpRequest, InvalidTarget> {
    Url::parse_target(ntex::util::ByteString::from(route.as_str())).map_err(InvalidTarget)?;
    Ok(TestRequest::with_uri(route.as_str())
        .method(Method::GET)
        .header(header::HOST, STATIC_RENDER_HOST)
        .header(header::ACCEPT, "text/html")
        .to_http_request())
}

#[cfg(test)]
#[path = "synthetic_specs.rs"]
mod specs;
