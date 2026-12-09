//! Proxy headers: the reference for an operator.
//!
//! The `ConnectionInfo` of ntex 4.8 uses `Forwarded`, `X-Forwarded-Host`, and
//! `X-Forwarded-Proto` only when the `WebAppConfig` of the request trusts them,
//! which it does not by default. Behind a reverse proxy, call
//! `WebAppConfig::set_forwarded` on the `WebAppConfig` that carries the values of
//! the adapter, and have the proxy overwrite these fields. The section "Form
//! redirect" of the rustdoc of [`get_server_fn_service`] gives the origin against
//! which the service of a server function reads a form redirect.
//!
//! The HTTP/1 service of ntex 4.8 does not check the `Host` field by default: it
//! hands to the application a request over HTTP/1.1 that has no `Host`, more than
//! one, or one that is not a host with an optional port. With
//! `HttpServiceConfig::set_host_validation(true)` in the `SharedCfg` of the
//! listener, it answers `400 Bad Request` to a request over HTTP/1 with more than
//! one `Host` field line or with a `Host` that is not a host with an optional
//! port, and to a request over HTTP/1.1 without `Host`; it takes an empty `Host`
//! value, and a request over HTTP/1.0 without `Host`. The setting does not change
//! HTTP/2.
//!
//! [`get_server_fn_service`]: crate::get_server_fn_service
