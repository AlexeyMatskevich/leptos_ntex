//! What the server functions of a process serve, as a test reads it.

use ntex::http::{Method, header};
use ntex::web::{App, test};

use super::{adapter, runtime};

/// The pairs that `server_fn_paths` lists, sorted by path and method, each
/// with the status and the body of the answer of `handle_server_fns`, routed
/// at `pattern`, to a call of that pair without arguments.
pub fn served(pattern: &'static str) -> Vec<(&'static str, String, u16, String)> {
    let mut listed: Vec<(&'static str, Method)> = adapter::server_fn_paths().collect();
    listed.sort_by(|a, b| (a.0, a.1.as_str()).cmp(&(b.0, b.1.as_str())));
    runtime::run(move || async move {
        let app = test::init_service(App::new().route(pattern, adapter::handle_server_fns())).await;
        let mut served = Vec::new();
        for (path, method) in listed {
            let request = test::TestRequest::with_uri(path)
                .method(method.clone())
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header(header::ACCEPT, "application/json")
                .to_request();
            let response = test::call_service(&app, request).await;
            let status = response.status().as_u16();
            let body = test::read_body(response).await;
            served.push((
                path,
                method.as_str().to_owned(),
                status,
                String::from_utf8_lossy(&body).into_owned(),
            ));
        }
        served
    })
}
