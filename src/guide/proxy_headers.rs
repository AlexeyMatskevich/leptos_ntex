//! Proxy headers: the reference for an operator.
//!
//! The `ConnectionInfo` of ntex 4.13 uses `Forwarded`, `X-Forwarded-Host`, and
//! `X-Forwarded-Proto` only when the `WebAppConfig` of the request trusts them,
//! which it does not by default. Behind a reverse proxy, call
//! `WebAppConfig::set_forwarded` on the `WebAppConfig` that carries the values of
//! the adapter, and have the proxy overwrite these fields. The section "Form
//! redirect" of the rustdoc of [`get_server_fn_service`] gives the origin against
//! which the service of a server function reads a form redirect.
//!
//! The HTTP/1 service of ntex 4.13 answers `400 Bad Request`, before the
//! application, to a request over HTTP/1.1 without `Host`, and to a request with
//! more than one `Host` field line, with an empty `Host` when its target has no
//! authority, or with a `Host` that has a byte that no host with an optional port
//! has, such as `@`. No setting turns that off.
//! `HttpServiceConfig::set_host_validation(true)` in the `SharedCfg` of the
//! listener adds the rest of the syntax of a host with an optional port, so that
//! `example.test:65536` is answered with `400` as well. The HTTP/2 service does not
//! check `Host`.
//!
//! The HTTP/1 service answers `400` also to a request over HTTP/1.1 whose method is
//! not `GET` and that has both `Connection: upgrade` and `Upgrade: websocket`: a
//! proxy is to send these two lines with WebSocket handshakes alone.
//!
//! [`get_server_fn_service`]: crate::get_server_fn_service
