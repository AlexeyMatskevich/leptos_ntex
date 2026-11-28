//! Process boundary contract for live ISR startup and read-only SSG deployment.

mod support;

use leptos_ntex_unofficial as adapter;

use futures::{StreamExt, channel::mpsc};
use leptos::prelude::*;
use leptos_meta::{MetaTags, provide_meta_context};
use leptos_ntex_unofficial::{
    ResponseOptions, generate_route_list_with_exclusions_and_ssg_and_context,
    register_leptos_routes,
};
use leptos_router::{
    SsrMode,
    components::{Route, Router, Routes},
    path,
    static_routes::StaticRoute,
};
use lets_expect::*;
use ntex::{
    http::{StatusCode, header},
    web::{App, test},
};
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use support::{
    http::Call,
    process,
    root::TempRoot,
    wire::{self, Framing, TcpPeer, Version},
};

/// Sends `event` from a worker process to the leaf.
fn emit(event: Value) {
    process::sent(event);
}

#[derive(Default)]
struct PageState {
    revision: AtomicUsize,
    subscriptions: AtomicUsize,
    triggers: Mutex<Vec<mpsc::Sender<()>>>,
}

impl PageState {
    fn subscribe(self: &Arc<Self>) -> impl futures::Stream<Item = ()> + Send + use<> {
        self.subscriptions.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = mpsc::channel(1);
        self.triggers.lock().unwrap().push(sender);
        let state = self.clone();
        futures::stream::unfold(receiver, move |mut receiver| {
            let state = state.clone();
            async move {
                // The adapter polls for the next event only after publishing
                // the render caused by the previous event. No timer is used.
                emit(json!({"event":"settled", "revision":state.revision.load(Ordering::SeqCst)}));
                receiver.next().await.map(|()| ((), receiver))
            }
        })
    }

    fn trigger(&self) -> bool {
        let mut senders = self.triggers.lock().unwrap();
        for sender in senders.iter_mut() {
            sender
                .try_send(())
                .expect("one outstanding fixture trigger");
        }
        !senders.is_empty()
    }
}

fn shell(state: Arc<PageState>) -> impl IntoView {
    provide_meta_context();
    let subscribed = state.clone();
    view! {
        <!DOCTYPE html>
        <html><head><MetaTags/></head><body>
            <Router><Routes fallback=|| "missing">
                <Route path=path!("/isr")
                    ssr=SsrMode::Static(StaticRoute::new().regenerate(move |_| subscribed.subscribe()))
                    view=move || {
                        let revision = state.revision.load(Ordering::SeqCst);
                        let response = expect_context::<ResponseOptions>();
                        response.set_status(StatusCode::from_u16(201 + revision as u16).unwrap());
                        response.append_header(header::HeaderName::from_static("x-isr-value"), header::HeaderValue::from_str(&format!("revision-{revision}")).unwrap());
                        response.append_header(header::HeaderName::from_static("x-isr-value"), header::HeaderValue::from_static("public"));
                        view! { <p>{format!("revision:{revision}")}</p> }
                    }
                />
            </Routes></Router>
        </body></html>
    }
}

async fn child_worker(role: String, root: String) {
    let state = Arc::new(PageState::default());
    state
        .revision
        .store(usize::from(role == "reader"), Ordering::SeqCst);
    let options = LeptosOptions::builder()
        .output_name("isr_restart")
        .site_root(root)
        .build();
    let app_fn = {
        let state = state.clone();
        move || shell(state.clone())
    };
    let (routes, generator) =
        generate_route_list_with_exclusions_and_ssg_and_context(app_fn.clone(), None, || {});
    let mut generator = Some(generator);
    let server_options = options.clone();
    let server = test::server(move |_: &()| {
        let options = server_options.clone();
        let routes = routes.clone();
        let app_fn = app_fn.clone();
        async move {
            App::new()
                .with_config(ntex::web::WebAppConfig::new().set_value(options))
                .configure(move |cfg| register_leptos_routes(cfg, routes.clone(), app_fn.clone()))
        }
    });
    emit(
        json!({"event":"ready", "pid":std::process::id(), "subscriptions":state.subscriptions.load(Ordering::SeqCst)}),
    );
    loop {
        let command = ntex::rt::spawn_blocking(process::told)
            .await
            .expect("join command reader")
            .expect("the leaf tells the worker its commands until it stops it");
        match command.trim() {
            "generate" => {
                generator
                    .take()
                    .expect("startup runs once")
                    .try_generate(&options)
                    .await
                    .expect("static generation");
                emit(
                    json!({"event":"generated", "subscriptions":state.subscriptions.load(Ordering::SeqCst)}),
                );
            }
            "read" => {
                let call = Call::get("/isr").header("host", server.addr().to_string());
                let mut peer = TcpPeer::connect(server.addr());
                peer.send(&wire::request(
                    &call,
                    Version::Http11,
                    Framing::ContentLength,
                ))
                .expect("the server takes the request");
                let wire::Framed { head, body } = peer.response(&call);
                let wire::Body::Complete(body) = body else {
                    panic!(
                        "the worker reads responses that have a body; revisit it for the status {}",
                        head.status
                    )
                };
                let status = head.status;
                let values = head
                    .values("x-isr-value")
                    .into_iter()
                    .map(|value| String::from_utf8(value.to_vec()).unwrap())
                    .collect::<Vec<_>>();
                let body = String::from_utf8(body).unwrap();
                emit(
                    json!({"event":"page", "status":status, "values":values, "body":body, "subscriptions":state.subscriptions.load(Ordering::SeqCst)}),
                );
            }
            "trigger" => {
                state.revision.store(2, Ordering::SeqCst);
                let notified = state.trigger();
                emit(json!({"event":"triggered", "notified":notified}));
            }
            "stop" => {
                server.stop().await;
                return;
            }
            other => panic!("unexpected parent command {other:?}"),
        }
    }
}

struct SiteRoot(TempRoot);
impl SiteRoot {
    fn new() -> Self {
        Self(TempRoot::new("isr_restart"))
    }
    /// Every regular file below the root with its relative path, so that the
    /// metadata directory's entries take part in the comparison.
    fn artifacts(&self) -> Vec<(String, Vec<u8>)> {
        fn collect(
            root: &std::path::Path,
            dir: &std::path::Path,
            files: &mut Vec<(String, Vec<u8>)>,
        ) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    collect(root, &path, files);
                } else {
                    let relative = path
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned();
                    files.push((relative, std::fs::read(&path).unwrap()));
                }
            }
        }
        let mut files = Vec::new();
        collect(&self.0, &self.0, &mut files);
        files.sort();
        files
    }
    /// A read-only deployment: files lose write permission and directories,
    /// including the metadata directory, stay traversable but immutable.
    fn make_read_only(&self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fn restrict(dir: &std::path::Path) {
                for entry in std::fs::read_dir(dir).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        restrict(&path);
                    } else {
                        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444))
                            .unwrap();
                    }
                }
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
            }
            restrict(&self.0);
        }
    }
}
impl Drop for SiteRoot {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
            let _ = std::fs::set_permissions(
                self.0.join(".leptos-static-metadata"),
                std::fs::Permissions::from_mode(0o755),
            );
        }
    }
}

/// A worker process of the leaf and the events that it sent before the one
/// that the leaf awaited, since events come in another order than the leaf
/// awaits them.
struct Worker {
    holder: process::Holder,
    pending: Vec<Value>,
}
impl Worker {
    fn start(role: &str, root: &SiteRoot) -> Self {
        let case = format!("{role} {}", root.0.path().display());
        Self {
            holder: process::held(&process::this_test(), &case),
            pending: Vec::new(),
        }
    }
    fn send(&mut self, command: &str) {
        self.holder.tell(command);
    }
    /// The first event named `event` that the worker sent and the leaf has
    /// not received; `Err` with the step when the worker sends none.
    fn receive(&mut self, event: &str) -> Result<Value, String> {
        if let Some(index) = self
            .pending
            .iter()
            .position(|value| value["event"] == event)
        {
            return Ok(self.pending.remove(index));
        }
        loop {
            let line = self
                .holder
                .received(&format!("the worker reports {event}"))?;
            let value: Value = match serde_json::from_str(&line) {
                Ok(value) => value,
                Err(error) => self
                    .holder
                    .refuse(format!("sent {line:?}, which is not an event: {error}")),
            };
            if value["event"] == event {
                return Ok(value);
            }
            self.pending.push(value);
        }
    }
    /// A step of preparation: [`Worker::receive`], which fails the leaf
    /// when the worker sends no such event.
    fn reach(&mut self, event: &str) -> Value {
        match self.receive(event) {
            Ok(value) => value,
            Err(why) => self
                .holder
                .refuse(format!("{why}; buffered {:?}", self.pending)),
        }
    }
    fn read_page(&mut self) -> Result<Value, String> {
        self.send("read");
        self.receive("page")
    }
    fn stop(mut self) -> bool {
        self.send("stop");
        self.holder.end() == Some(0)
    }
}

#[derive(Clone, Copy)]
enum ServingMode {
    Live,
    ReadOnly,
}
#[derive(Debug)]
struct RestartObservation {
    writer: Result<Value, String>,
    before_startup: Result<Value, String>,
    after_startup: Result<Value, String>,
    final_page: Result<Value, String>,
    writer_exited: bool,
    reader_exited: bool,
    different_processes: bool,
    writer_pid: u64,
    reader_pid: u64,
    subscriptions: usize,
    artifacts_unchanged: bool,
}

#[allow(
    clippy::disallowed_methods,
    reason = "the child observes its System and the end of that System"
)]
fn restart_observation(mode: ServingMode) -> RestartObservation {
    process::play(|case| {
        let (role, root) = case
            .split_once(' ')
            .expect("the case of a worker is `<role> <root>`");
        ntex::rt::System::new(
            "isr-restart-worker",
            leptos_ntex_unofficial::RequestRuntime::new(ntex::rt::DefaultRuntime),
        )
        .block_on(child_worker(role.to_owned(), root.to_owned()));
    });
    let root = SiteRoot::new();
    let mut writer = Worker::start("writer", &root);
    let writer_ready = writer.reach("ready");
    writer.send("generate");
    writer.reach("generated");
    writer.reach("settled");
    let writer_page = writer.read_page();
    let writer_exited = writer.stop();
    let artifacts = root.artifacts();
    if matches!(mode, ServingMode::ReadOnly) {
        root.make_read_only();
    }
    // The end of the writer above precedes the start of the reader: no
    // callbacks or Owner survive from it.
    let mut reader = Worker::start("reader", &root);
    let reader_ready = reader.reach("ready");
    let before_startup = reader.read_page();
    let (after_startup, final_page) = match mode {
        ServingMode::Live => {
            reader.send("generate");
            let generated = reader.reach("generated");
            if generated["subscriptions"].as_u64().unwrap() > 0 {
                reader.reach("settled");
            }
            let after_startup = reader.read_page();
            reader.send("trigger");
            if reader.reach("triggered")["notified"] == true {
                reader.reach("settled");
            }
            (after_startup, reader.read_page())
        }
        ServingMode::ReadOnly => (reader.read_page(), reader.read_page()),
    };
    let subscriptions = final_page
        .as_ref()
        .map_or(0, |page| page["subscriptions"].as_u64().unwrap() as usize);
    let reader_exited = reader.stop();
    let observation = RestartObservation {
        writer: writer_page,
        before_startup,
        after_startup,
        final_page,
        writer_exited,
        reader_exited,
        different_processes: writer_ready["pid"] != reader_ready["pid"],
        writer_pid: writer_ready["pid"].as_u64().unwrap(),
        reader_pid: reader_ready["pid"].as_u64().unwrap(),
        subscriptions,
        artifacts_unchanged: artifacts == root.artifacts(),
    };
    eprintln!(
        "ISR process transition {} -> {}: {observation:?}",
        observation.writer_pid, observation.reader_pid
    );
    observation
}

fn is_revision(
    revision: usize,
    subscriptions: usize,
) -> impl Fn(&Result<Value, String>) -> AssertionResult {
    move |page| {
        let page = match page {
            Ok(page) => page,
            Err(step) => {
                return Err(AssertionError::new(vec![format!(
                    "Expected revision {revision}; received no page: {step}"
                )]));
            }
        };
        let expected_values = json!([format!("revision-{revision}"), "public"]);
        if page["status"] == 201 + revision
            && page["values"] == expected_values
            && page["body"]
                .as_str()
                .is_some_and(|body| body.contains(&format!("<p>revision:{revision}</p>")))
            && page["subscriptions"] == subscriptions
        {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "Expected revision {revision}, status {}, repeated headers {expected_values}, subscriptions {subscriptions}; received {page}",
                201 + revision
            )]))
        }
    }
}

lets_expect! {
    expect(restart_observation(mode)) as static_service_after_process_restart {
        let mode = ServingMode::Live;
        to resumes_regeneration_with_one_new_subscription {
            have(writer) is_revision(0, 1),
            have(before_startup) is_revision(0, 0),
            have(after_startup) is_revision(1, 1),
            have(final_page) is_revision(2, 1),
            have(writer_exited) equal(true), have(reader_exited) equal(true),
            have(different_processes) equal(true), have(subscriptions) equal(1_usize),
            have(artifacts_unchanged) equal(false),
        }
        when deployed_as_read_only_ssg {
            let mode = ServingMode::ReadOnly;
            to preserves_the_snapshot_without_installing_a_subscription {
                have(writer) is_revision(0, 1),
                have(before_startup) is_revision(0, 0),
                have(after_startup) is_revision(0, 0),
                have(final_page) is_revision(0, 0),
                have(writer_exited) equal(true), have(reader_exited) equal(true),
                have(different_processes) equal(true), have(subscriptions) equal(0_usize),
                have(artifacts_unchanged) equal(true),
            }
        }
    }
}
