//! Serves a page, a server function and a statically generated page on a free
//! local port, sends one request to each, and returns an error unless every
//! answer has status 200 and the expected body.

use leptos::{config::LeptosOptions, prelude::*};
use leptos_meta::{MetaTags, provide_meta_context};
use leptos_ntex_unofficial::{
    LeptosServerFnConfig, file_and_error_handler, generate_route_list_with_ssg, handle_server_fns,
    register_leptos_routes, site_pkg_dir_service,
};
use leptos_router::{
    SsrMode,
    components::{Route, Router, Routes},
    path,
    static_routes::StaticRoute,
};
use ntex::{
    SharedCfg,
    client::Client,
    http::{Method, StatusCode, header},
    web::{self, App as NtexApp, WebAppConfig},
};
use std::{io, net::TcpListener};

#[server(prefix = "/api", endpoint = "add", server = leptos_ntex_unofficial::NtexServerFnBackend)]
pub async fn add(a: i32, b: i32) -> Result<i32, ServerFnError> {
    Ok(a + b)
}

#[component]
fn App() -> impl IntoView {
    provide_meta_context();
    view! {
        <Router>
            <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                <Route path=path!("/") view=|| view! { <h1>"Hello, ntex!"</h1> }/>
                <Route
                    path=path!("/static")
                    ssr=SsrMode::Static(StaticRoute::new())
                    view=|| view! { <h1>"Static page"</h1> }
                />
            </Routes>
        </Router>
    }
}

fn shell(_: LeptosOptions) -> impl IntoView {
    view! {
        <!DOCTYPE html>
        <html><head><MetaTags/></head><body><App/></body></html>
    }
}

/// What a request must get back besides status 200.
enum Body {
    Contains(&'static str),
    Equals(&'static str),
}

struct Request {
    method: Method,
    path: &'static str,
    form: Option<&'static str>,
    expected: Body,
}

const REQUESTS: [Request; 3] = [
    Request {
        method: Method::GET,
        path: "/",
        form: None,
        expected: Body::Contains("<h1>Hello, ntex!</h1>"),
    },
    Request {
        method: Method::POST,
        path: "/api/add",
        form: Some("a=2&b=3"),
        expected: Body::Equals("5"),
    },
    Request {
        method: Method::GET,
        path: "/static",
        form: None,
        expected: Body::Contains("<h1>Static page</h1>"),
    },
];

fn main() -> io::Result<()> {
    ntex::rt::System::new(
        "consumer",
        leptos_ntex_unofficial::RequestRuntime::new(ntex::rt::DefaultRuntime),
    )
    .block_on(run())
}

async fn run() -> io::Result<()> {
    let site_root = std::env::temp_dir().join(format!("consumer-site-{}", std::process::id()));
    std::fs::create_dir_all(&site_root)?;
    let result = serve_and_request(&site_root).await;
    std::fs::remove_dir_all(&site_root)?;
    result
}

async fn serve_and_request(site_root: &std::path::Path) -> io::Result<()> {
    let options = LeptosOptions::builder()
        .output_name("consumer")
        .site_root(site_root.to_string_lossy().into_owned())
        .site_pkg_dir("pkg")
        .build();
    let (routes, generator) = generate_route_list_with_ssg({
        let options = options.clone();
        move || shell(options.clone())
    });
    generator
        .try_generate(&options)
        .await
        .map_err(|error| io::Error::other(format!("static generation failed: {error}")))?;

    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let address = listener.local_addr()?;
    let server = web::server(move |_: &()| {
        let routes = routes.clone();
        let options = options.clone();
        async move {
            let app_options = options.clone();
            NtexApp::new()
                .with_config(
                    WebAppConfig::new()
                        .set_value(options.clone())
                        .set_value(LeptosServerFnConfig::new()),
                )
                .configure(move |cfg| {
                    cfg.service(site_pkg_dir_service(&options));
                    cfg.route("/api/{tail}*", handle_server_fns());
                    let options = app_options.clone();
                    register_leptos_routes(cfg, routes.clone(), move || shell(options.clone()));
                })
                .route("/{tail}*", file_and_error_handler(shell))
        }
    })
    .workers(1)
    .listen(listener, SharedCfg::default())?
    .run();

    let client = Client::new();
    let mut failures = Vec::new();
    for request in &REQUESTS {
        let outcome = send(&client, &format!("http://{address}"), request).await;
        match outcome {
            Ok(()) => println!("ok: {} {}", request.method, request.path),
            Err(failure) => {
                println!("FAILED: {} {}: {failure}", request.method, request.path);
                failures.push(failure);
            }
        }
    }
    server.stop(true).await;
    if failures.is_empty() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{} of {} requests failed",
            failures.len(),
            REQUESTS.len()
        )))
    }
}

async fn send(client: &Client, origin: &str, request: &Request) -> Result<(), String> {
    let builder = client.request(request.method.clone(), format!("{origin}{}", request.path));
    let response = match request.form {
        Some(form) => {
            builder
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .send_body(form)
                .await
        }
        None => builder.send().await,
    }
    .map_err(|error| format!("request failed: {error}"))?;
    let status = response.status();
    let body = response
        .body()
        .await
        .map_err(|error| format!("reading the body failed: {error}"))?;
    let body = String::from_utf8_lossy(&body);
    let body_matches = match request.expected {
        Body::Contains(text) => body.contains(text),
        Body::Equals(text) => body == text,
    };
    if status == StatusCode::OK && body_matches {
        Ok(())
    } else {
        Err(format!("status {status}, body {body:?}"))
    }
}
