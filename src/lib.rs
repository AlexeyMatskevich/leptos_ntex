#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![deny(clippy::missing_errors_doc)]
#![doc = include_str!("../README.md")]

pub mod config;
mod diag;
mod digest;
mod entry;
mod environment;
pub mod extract;
mod field;
pub mod files;
mod fs_boundary;
pub mod guide;
pub mod leptos_routes;
mod owner;
mod path;
mod payload;
mod platform;
pub mod render;
mod representation;
pub mod request;
pub mod response;
pub mod routes;
pub mod server_fn;
pub mod static_routes;
mod synthetic;

pub use config::{
    DEFAULT_PAYLOAD_LIMIT, DEFAULT_WS_CHANNEL_BUFFER, LeptosServerFnConfig, PanicResponse,
};
pub use extract::{extract, extract_with_state};
pub use files::{
    file_and_error_handler, file_and_error_handler_with_context, site_pkg_dir_service,
};
pub use leptos_routes::{
    LeptosRoutes, leptos_routes_service, leptos_routes_service_with_context, register_leptos_routes,
};
pub use render::{
    handle_response_inner, render_app_async, render_app_async_with_context, render_app_to_stream,
    render_app_to_stream_in_order, render_app_to_stream_in_order_with_context,
    render_app_to_stream_with_context, render_app_to_stream_with_context_and_replace_blocks,
};
pub use request::{REQUEST_RUNTIME, Request, RequestAccessError, RequestRuntime, RequestScope};
pub use response::{PinnedHtmlStream, ResponseOptions, ResponseParts, redirect};
pub use routes::{
    NtexRouteListing, generate_route_list, generate_route_list_with_exclusions,
    generate_route_list_with_exclusions_and_ssg,
    generate_route_list_with_exclusions_and_ssg_and_context, generate_route_list_with_ssg,
    try_init_executor,
};
pub use server_fn::{
    NtexExecutor, NtexRequest, NtexServerFnBackend, NtexServerResponse, generate_request_and_parts,
    get_server_fn_service, handle_server_fns, handle_server_fns_with_context, register_explicit,
    server_fn_paths,
};
pub use static_routes::{
    StaticGenerationError, StaticGenerationReport, StaticPolicyError, StaticRouteGenerator,
    StaticRoutePolicy, StaticStorageError, StaticStorageLimits, StaticWorkLimits,
};

#[cfg(test)]
pub(crate) mod checkpoint;
#[cfg(test)]
mod tests;
