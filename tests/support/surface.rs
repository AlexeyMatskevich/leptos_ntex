//! The public surface of the adapter: each name of the crate root with its
//! class, [`Runs`].
//!
//! The table [`SURFACE`] imports each of its names from the crate root, so a
//! name that the root stops exporting fails to compile; the specification
//! `tests/public_surface.rs` compares the table with the public names that
//! it reads in the sources. A type is classified as a whole, with its
//! methods.

use super::adapter;

/// The class of a public name, by two things that the code of the adapter
/// does through it: whether it installs the executor of the adapter, that
/// is calls `entry::install`, directly or through `entry::process`, and
/// whether a request is answered through `entry::serve`, in a route built by
/// `entry::route` or otherwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runs {
    /// Installs the executor of the adapter, and builds routes whose requests
    /// are answered through `entry::serve`, or, as `handle_response_inner`,
    /// answers through `entry::serve` a request that a handler of the
    /// application passes to it.
    ApplicationRoute,
    /// Builds a route whose requests are answered through `entry::serve`,
    /// without installing the executor of the adapter.
    PlainRoute,
    /// Installs the executor of the adapter, and answers no request through
    /// `entry::serve`.
    Start,
    /// None of the other classes: neither installs the executor of the
    /// adapter nor answers a request through `entry::serve`, such as
    /// settings, types, and functions that the application calls while it
    /// runs.
    No,
}

/// Declares [`SURFACE`] and imports each of its names from the crate root.
macro_rules! surface {
    ($($name:ident: $runs:ident,)*) => {
        /// Each name of the crate root, with its class.
        pub const SURFACE: &[(&str, Runs)] = &[$((stringify!($name), Runs::$runs)),*];

        #[allow(
            unused_imports,
            reason = "each import is the check that its name is public at the crate root"
        )]
        mod reached {
            $(pub use super::adapter::$name;)*
        }
    };
}

surface! {
    DEFAULT_PAYLOAD_LIMIT: No,
    DEFAULT_WS_CHANNEL_BUFFER: No,
    LeptosServerFnConfig: No,
    PanicResponse: No,
    extract: No,
    extract_with_err: No,
    file_and_error_handler: ApplicationRoute,
    file_and_error_handler_with_context: ApplicationRoute,
    site_pkg_dir_service: PlainRoute,
    LeptosRoutes: ApplicationRoute,
    register_leptos_routes: ApplicationRoute,
    handle_response_inner: ApplicationRoute,
    render_app_async: ApplicationRoute,
    render_app_async_with_context: ApplicationRoute,
    render_app_to_stream: ApplicationRoute,
    render_app_to_stream_in_order: ApplicationRoute,
    render_app_to_stream_in_order_with_context: ApplicationRoute,
    render_app_to_stream_with_context: ApplicationRoute,
    render_app_to_stream_with_context_and_replace_blocks: ApplicationRoute,
    Request: No,
    RequestAccessError: No,
    RequestRuntime: No,
    RequestScope: No,
    PinnedHtmlStream: No,
    ResponseOptions: No,
    ResponseParts: No,
    redirect: No,
    NtexRouteListing: No,
    generate_route_list: Start,
    generate_route_list_with_exclusions: Start,
    generate_route_list_with_exclusions_and_ssg: Start,
    generate_route_list_with_exclusions_and_ssg_and_context: Start,
    generate_route_list_with_ssg: Start,
    try_init_executor: Start,
    NtexExecutor: No,
    NtexRequest: No,
    NtexServerFnBackend: No,
    NtexServerResponse: No,
    generate_request_and_parts: No,
    get_server_fn_service: Start,
    handle_server_fns: ApplicationRoute,
    handle_server_fns_with_context: ApplicationRoute,
    register_explicit: No,
    server_fn_paths: No,
    StaticGenerationError: No,
    StaticGenerationReport: No,
    StaticPolicyError: No,
    StaticRouteGenerator: Start,
    StaticRoutePolicy: No,
    StaticStorageError: No,
    StaticStorageLimits: No,
    StaticWorkLimits: No,
}

/// Moves out the public field `.0` of [`adapter::ResponseOptions`],
/// [`adapter::NtexRequest`] and [`adapter::NtexServerResponse`], so that an
/// integration test target, where `adapter` is another crate, compiles only
/// while these fields are public. In the unit tests of the library `adapter`
/// is the crate itself, and a field visible in the crate is enough.
fn public_fields(
    options: adapter::ResponseOptions,
    request: adapter::NtexRequest,
    response: adapter::NtexServerResponse,
) {
    let _ = (options.0, request.0, response.0);
}
