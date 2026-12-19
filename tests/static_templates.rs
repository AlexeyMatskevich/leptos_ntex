//! Render templates for successive generations of one static representation.
mod support;

use leptos_ntex_unofficial as adapter;

use futures::{
    StreamExt,
    channel::{mpsc, oneshot},
};
use leptos::prelude::*;
use leptos_ntex_unofficial::{
    LeptosRoutes, Request, generate_route_list_with_exclusions_and_ssg_and_context,
};
use leptos_router::{
    SsrMode,
    components::{Route, Router, Routes},
    path,
    static_routes::StaticRoute,
};
use lets_expect::*;
use ntex::{
    http::StatusCode,
    web::{App, test},
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

#[derive(Clone, Copy)]
struct Marker(u8);
#[derive(Default)]
struct Signals {
    subscriptions: AtomicUsize,
    /// The number of renders of the template `updated` so far.
    renders: AtomicUsize,
    senders: Mutex<Vec<mpsc::Sender<()>>>,
    settled: Mutex<Option<oneshot::Sender<()>>>,
}
impl Signals {
    fn subscribe(self: &Arc<Self>) -> impl futures::Stream<Item = ()> + Send + use<> {
        self.subscriptions.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = mpsc::channel(1);
        self.senders.lock().unwrap().push(sender);
        let signals = self.clone();
        futures::stream::unfold(receiver, move |mut receiver| {
            let signals = signals.clone();
            async move {
                if let Some(settled) = signals.settled.lock().unwrap().take() {
                    let _ = settled.send(());
                }
                receiver.next().await.map(|()| ((), receiver))
            }
        })
    }
}
/// The page of the template `source`; a render of the template `updated`
/// also prints its number, counted from one.
fn shell(source: &'static str, signals: Arc<Signals>) -> impl IntoView {
    let counted = signals.clone();
    let render = move || match source {
        "updated" => format!(
            ";render:{}",
            counted.renders.fetch_add(1, Ordering::SeqCst) + 1
        ),
        _ => String::new(),
    };
    view! { <Router><Routes fallback=|| "missing">
        <Route path=path!("/template") ssr=SsrMode::Static(StaticRoute::new().regenerate(move |_| signals.subscribe()))
            view=move || format!("marker:{:?};method:{:?};source:{source};path:{}{}", use_context::<Marker>().map(|m| m.0), use_context::<leptos_router::Method>(), expect_context::<Request>().with(|request| request.path().to_owned()).unwrap(), render())/>
    </Routes></Router> }
}
#[derive(Debug)]
struct Observation {
    requested: String,
    regenerated: String,
    /// The body of the answer to a request made once the page was
    /// regenerated.
    served_after_regeneration: String,
    subscriptions: usize,
}
async fn observe(startup: bool) -> Observation {
    let root = support::root::TempRoot::new("static_template");
    let options = LeptosOptions::builder()
        .output_name("template")
        .site_root(root.to_string_lossy().into_owned())
        .build();
    let signals = Arc::new(Signals::default());
    let initial = {
        let signals = signals.clone();
        move || shell("initial", signals.clone())
    };
    let (routes, generator) =
        generate_route_list_with_exclusions_and_ssg_and_context(initial.clone(), None, || {
            provide_context(Marker(10))
        });
    if startup {
        generator
            .try_generate(&options)
            .await
            .expect("static generation");
    } else {
        drop(generator);
        let app = test::init_service(
            App::new()
                .with_config(ntex::web::WebAppConfig::new().set_value(options.clone()))
                .leptos_routes_with_context(
                    routes.clone(),
                    || provide_context(Marker(10)),
                    initial,
                ),
        )
        .await;
        let response =
            test::call_service(&app, test::TestRequest::with_uri("/template").to_request()).await;
        assert_eq!(response.status(), StatusCode::OK, "initial render");
        let _ = test::read_body(response).await;
    }
    std::fs::remove_file(root.join("template.html")).unwrap();
    let updated = {
        let signals = signals.clone();
        move || shell("updated", signals.clone())
    };
    let app = test::init_service(
        App::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options))
            .leptos_routes_with_context(routes, || provide_context(Marker(20)), updated),
    )
    .await;
    let response =
        test::call_service(&app, test::TestRequest::with_uri("/template").to_request()).await;
    assert_eq!(response.status(), StatusCode::OK, "subsequent render");
    let requested = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
    let (settled_tx, settled) = oneshot::channel();
    *signals.settled.lock().unwrap() = Some(settled_tx);
    for sender in signals.senders.lock().unwrap().iter_mut() {
        sender.try_send(()).unwrap();
    }
    settled
        .await
        .expect("subscription polls again after publishing its trigger");
    let regenerated = std::fs::read_to_string(root.join("template.html")).unwrap();
    let subscriptions = signals.subscriptions.load(Ordering::SeqCst);
    let response =
        test::call_service(&app, test::TestRequest::with_uri("/template").to_request()).await;
    let served_after_regeneration =
        String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
    Observation {
        requested,
        regenerated,
        served_after_regeneration,
        subscriptions,
    }
}
fn run(startup: bool) -> Observation {
    support::runtime::run(move || observe(startup))
}
/// Whether a body holds the render number `render` of the template
/// `updated`.
fn uses_updated_template(render: usize) -> impl Fn(&String) -> AssertionResult {
    move |body| {
        let expected = format!(
            "marker:Some(20);method:Some(Get);source:updated;path:/template;render:{render}"
        );
        if body.contains(&expected) {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "expected rendered template {expected:?}, got {body:?}"
            )]))
        }
    }
}
lets_expect! {
    expect(run(startup)) as static_render_template {
        let startup=true;
        to uses_the_new_template_for_a_cache_miss { have(requested) uses_updated_template(1) }
        to uses_the_new_template_for_regeneration { have(regenerated) uses_updated_template(2), have(served_after_regeneration) uses_updated_template(2) }
        to keeps_one_subscription { have(subscriptions) equal(1usize) }
        when first_generation_is_on_demand {
            let startup=false;
            to uses_the_new_template_for_a_cache_miss { have(requested) uses_updated_template(1) }
            to uses_the_new_template_for_regeneration { have(regenerated) uses_updated_template(2), have(served_after_regeneration) uses_updated_template(2) }
            to keeps_one_subscription { have(subscriptions) equal(1usize) }
        }
    }
}
