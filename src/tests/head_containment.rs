//! A HEAD request of a streamed page never runs the deferred work that the
//! body of the response to GET carries.

use super::support::{
    http::Call,
    wire::{self, Framing, MemoryPeer, Version},
};
use leptos::prelude::*;
use lets_expect::*;
use ntex::web::App;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// The release of the deferred fragment, which [`ReleaseAfterTheHandler`]
/// sends once.
type Release = std::rc::Rc<std::cell::RefCell<Option<futures::channel::oneshot::Sender<()>>>>;

/// A middleware of the application that sends its [`Release`] once the
/// handler has returned its response, so that from then on only a poll of
/// the body of that response can run the deferred fragment.
struct ReleaseAfterTheHandler(Release);

impl<S, St> ntex::service::Middleware<S, St> for ReleaseAfterTheHandler {
    type Service = ReleasingService<S>;

    fn create(&self, _: &St, service: S) -> Self::Service {
        ReleasingService {
            service,
            release: std::rc::Rc::clone(&self.0),
        }
    }
}

/// The service of [`ReleaseAfterTheHandler`].
struct ReleasingService<S> {
    service: S,
    release: Release,
}

impl<S, St, In> ntex::service::Service<St, ntex::web::WebRequest<In>> for ReleasingService<S>
where
    S: ntex::service::Service<St, ntex::web::WebRequest<In>, Res = ntex::web::WebResponse>,
{
    type Res = ntex::web::WebResponse;
    type Error = S::Error;

    ntex::forward!(St, service);

    async fn call(
        &self,
        req: ntex::web::WebRequest<In>,
        ctx: ntex::service::Ctx<'_, Self, St>,
    ) -> Result<ntex::web::WebResponse, S::Error> {
        let response = ctx.call(&self.service, req).await?;
        if let Some(release) = self.release.borrow_mut().take() {
            let _ = release.send(());
        }
        Ok(response)
    }
}

/// Sends `method` to `/`, a streamed SSR route whose deferred fragment
/// waits for the release that [`ReleaseAfterTheHandler`] sends, and then GET
/// `/next` on the same connection. Returns the status and the number of body
/// bytes of the response to `method`, and whether the fragment ran by the
/// time the response to `/next` was read; bytes after the head of a
/// response to HEAD fail the read of that response.
async fn deferred_fragment(method: &'static str) -> (u16, bool, usize) {
    let rendered = Arc::new(AtomicBool::new(false));
    let (release_tx, release_rx) = futures::channel::oneshot::channel::<()>();
    let release_rx = Arc::new(std::sync::Mutex::new(Some(release_rx)));
    let flag = rendered.clone();
    let app_fn = move || {
        let flag = flag.clone();
        let release_rx = release_rx.lock().unwrap().take();
        view! {
            <Suspense fallback=|| "loading">
                {Suspend::new(async move {
                    if let Some(release) = release_rx {
                        let _ = release.await;
                    }
                    flag.store(true, Ordering::SeqCst);
                    "deferred"
                })}
            </Suspense>
        }
    };
    let release = std::rc::Rc::new(std::cell::RefCell::new(Some(release_tx)));
    let mut peer = MemoryPeer::serve(
        App::new()
            .middleware(ReleaseAfterTheHandler(release))
            .with_config(
                ntex::web::WebAppConfig::new()
                    .set_value(LeptosOptions::builder().output_name("head").build()),
            )
            .route(
                "/",
                crate::render_app_to_stream::<_, (), ()>(app_fn, leptos_router::Method::Get),
            )
            .route("/next", ntex::web::get().to(|| async { "next" })),
    )
    .await;
    let page = Call {
        method,
        ..Call::get("/").header("host", "example.test")
    };
    let next = Call::get("/next").header("host", "example.test");
    let mut bytes = wire::request(&page, Version::Http11, Framing::ContentLength);
    bytes.extend(wire::request(
        &next,
        Version::Http11,
        Framing::ContentLength,
    ));
    peer.send(&bytes);
    let response = peer.response(&page).await;
    let length = match response.body {
        wire::Body::Complete(body) => body.len(),
        wire::Body::Forbidden => 0,
    };
    let _ = peer.response(&next).await;
    (
        response.head.status,
        rendered.load(Ordering::SeqCst),
        length,
    )
}

fn head_skips_the_body((status, rendered, length): &(u16, bool, usize)) -> AssertionResult {
    if *status == 200 && !*rendered && *length == 0 {
        Ok(())
    } else {
        Err(AssertionError::new(vec![format!(
            "expected 200 with no deferred work and an empty body, observed status {status}, rendered {rendered}, {length} body bytes"
        )]))
    }
}
fn get_renders_the_fragment((status, rendered, length): &(u16, bool, usize)) -> AssertionResult {
    if *status == 200 && *rendered && *length > 0 {
        Ok(())
    } else {
        Err(AssertionError::new(vec![format!(
            "expected 200 with the deferred fragment rendered, observed status {status}, rendered {rendered}, {length} body bytes"
        )]))
    }
}

lets_expect! {
    expect(crate::tests::support::runtime::run(move || deferred_fragment(method))) as the_streamed_route {
        let method = "HEAD";
        to answers_head_without_running_deferred_work { head_skips_the_body }
        when the_method_is_get {
            let method = "GET";
            to renders_the_deferred_fragment { get_renders_the_fragment }
        }
    }
}
