//! The spans of the adapter that the registration of the route of a page
//! enters.
//!
//! The subscriber that records them is the global default of this process,
//! installed by [`install`] before a leaf registers a route; it records the
//! spans that each thread enters for that thread alone, so the leaves can
//! run on threads side by side.

#![cfg(feature = "tracing")]

use leptos::prelude::*;
use leptos_ntex_unofficial as adapter;
use leptos_router::{Method, SsrMode, static_routes::StaticRoute};
use lets_expect::*;
use std::cell::RefCell;
use std::sync::{Mutex, Once};
use tracing::{Event, Metadata, Subscriber, span};

/// The mode of the page whose route is registered.
#[derive(Clone, Copy, Debug)]
enum Rendered {
    OutOfOrder,
    PartiallyBlocked,
    InOrder,
    Async,
    Static,
}

/// What registers the route of the page.
#[derive(Clone, Copy, Debug)]
enum RegisteredBy {
    /// `LeptosRoutes::leptos_routes` on the `App`, for a listing of the mode
    /// for `GET`.
    LeptosRoutes,
    /// The `render_app_*_with_context` builder of the mode for `GET`, through
    /// `App::route`.
    Builder,
}

thread_local! {
    /// The spans of the adapter that this thread entered, as
    /// `<depth> <name> <target>`, and the depth of the spans of the adapter
    /// that it is in.
    static ENTERED: RefCell<(Vec<String>, usize)> = const { RefCell::new((Vec::new(), 0)) };
}

/// Records, for each thread, the spans of a target of the adapter that the
/// thread enters.
struct Recording {
    /// The metadata of each span, by its id less one.
    spans: Mutex<Vec<&'static Metadata<'static>>>,
}

impl Recording {
    /// The metadata of the span `id`, when its target is of the adapter.
    fn of_the_adapter(&self, id: &span::Id) -> Option<&'static Metadata<'static>> {
        let metadata = self.spans.lock().unwrap()[id.into_u64() as usize - 1];
        metadata
            .target()
            .starts_with("leptos_ntex_unofficial")
            .then_some(metadata)
    }
}

impl Subscriber for Recording {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, span: &span::Attributes<'_>) -> span::Id {
        let mut spans = self.spans.lock().unwrap();
        spans.push(span.metadata());
        span::Id::from_u64(spans.len() as u64)
    }
    fn record(&self, _: &span::Id, _: &span::Record<'_>) {}
    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
    fn event(&self, _: &Event<'_>) {}
    fn enter(&self, id: &span::Id) {
        if let Some(metadata) = self.of_the_adapter(id) {
            ENTERED.with(|entered| {
                let (spans, depth) = &mut *entered.borrow_mut();
                spans.push(format!("{depth} {} {}", metadata.name(), metadata.target()));
                *depth += 1;
            });
        }
    }
    fn exit(&self, id: &span::Id) {
        if self.of_the_adapter(id).is_some() {
            ENTERED.with(|entered| entered.borrow_mut().1 -= 1);
        }
    }
}

/// Installs [`Recording`] as the global default subscriber of this process,
/// once.
fn install() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        tracing::subscriber::set_global_default(Recording {
            spans: Mutex::new(Vec::new()),
        })
        .expect("this test installs the only subscriber of its process");
    });
}

fn page() -> impl IntoView {
    "page"
}

/// The spans of the adapter that this thread enters while `registered_by`
/// registers the route of a page of `rendered`.
fn registration_spans(rendered: Rendered, registered_by: RegisteredBy) -> Vec<String> {
    install();
    ENTERED.with(|entered| *entered.borrow_mut() = (Vec::new(), 0));
    ntex::rt::System::build()
        .testing()
        .build(ntex::rt::DefaultRuntime)
        .block_on(async move {
            let app = ntex::web::App::new();
            let app = match registered_by {
                RegisteredBy::LeptosRoutes => {
                    use adapter::LeptosRoutes as _;
                    let mode = match rendered {
                        Rendered::OutOfOrder => SsrMode::OutOfOrder,
                        Rendered::PartiallyBlocked => SsrMode::PartiallyBlocked,
                        Rendered::InOrder => SsrMode::InOrder,
                        Rendered::Async => SsrMode::Async,
                        Rendered::Static => SsrMode::Static(StaticRoute::new()),
                    };
                    app.leptos_routes(
                        vec![adapter::NtexRouteListing::new(
                            "/page".to_owned(),
                            mode,
                            [Method::Get],
                            Vec::new(),
                        )],
                        page,
                    )
                }
                RegisteredBy::Builder => {
                    let route = match rendered {
                        Rendered::OutOfOrder => adapter::render_app_to_stream_with_context::<
                            _,
                            ntex::web::DefaultError,
                        >(|| {}, page, Method::Get),
                        Rendered::PartiallyBlocked => {
                            adapter::render_app_to_stream_with_context_and_replace_blocks(
                                || {},
                                page,
                                Method::Get,
                                true,
                            )
                        }
                        Rendered::InOrder => adapter::render_app_to_stream_in_order_with_context(
                            || {},
                            page,
                            Method::Get,
                        ),
                        Rendered::Async => {
                            adapter::render_app_async_with_context(|| {}, page, Method::Get)
                        }
                        Rendered::Static => {
                            unreachable!("no builder of the adapter renders a static page")
                        }
                    };
                    app.route("/page", route)
                }
            };
            drop(app);
        });
    ENTERED.with(|entered| std::mem::take(&mut entered.borrow_mut().0))
}

lets_expect! {
    expect(registration_spans(rendered, registered_by)) as the_spans_of_the_registration_of_a_page_route {
        let registered_by = RegisteredBy::LeptosRoutes;

        when the_page_renders_out_of_order {
            let rendered = Rendered::OutOfOrder;
            to are_the_spans_of_the_out_of_order_builders {
                equal(vec![
                    "0 render_app_to_stream_with_context leptos_ntex_unofficial::render".to_owned(),
                    "1 render_app_to_stream_with_context_and_replace_blocks leptos_ntex_unofficial::render".to_owned(),
                ])
            }
            when the_builder_registers_it {
                let registered_by = RegisteredBy::Builder;
                to are_the_spans_of_the_out_of_order_builders {
                    equal(vec![
                        "0 render_app_to_stream_with_context leptos_ntex_unofficial::render".to_owned(),
                        "1 render_app_to_stream_with_context_and_replace_blocks leptos_ntex_unofficial::render".to_owned(),
                    ])
                }
            }
        }
        when the_page_renders_partially_blocked {
            let rendered = Rendered::PartiallyBlocked;
            to is_the_span_of_the_builder_that_replaces_blocks {
                equal(vec!["0 render_app_to_stream_with_context_and_replace_blocks leptos_ntex_unofficial::render".to_owned()])
            }
            when the_builder_registers_it {
                let registered_by = RegisteredBy::Builder;
                to is_the_span_of_the_builder_that_replaces_blocks {
                    equal(vec!["0 render_app_to_stream_with_context_and_replace_blocks leptos_ntex_unofficial::render".to_owned()])
                }
            }
        }
        when the_page_renders_in_order {
            let rendered = Rendered::InOrder;
            to is_the_span_of_the_in_order_builder {
                equal(vec!["0 render_app_to_stream_in_order_with_context leptos_ntex_unofficial::render".to_owned()])
            }
            when the_builder_registers_it {
                let registered_by = RegisteredBy::Builder;
                to is_the_span_of_the_in_order_builder {
                    equal(vec!["0 render_app_to_stream_in_order_with_context leptos_ntex_unofficial::render".to_owned()])
                }
            }
        }
        when the_page_renders_async {
            let rendered = Rendered::Async;
            to is_the_span_of_the_async_builder {
                equal(vec!["0 render_app_async_with_context leptos_ntex_unofficial::render".to_owned()])
            }
            when the_builder_registers_it {
                let registered_by = RegisteredBy::Builder;
                to is_the_span_of_the_async_builder {
                    equal(vec!["0 render_app_async_with_context leptos_ntex_unofficial::render".to_owned()])
                }
            }
        }
        when the_page_is_static {
            let rendered = Rendered::Static;
            to enters_no_span_of_the_adapter { equal(Vec::<String>::new()) }
        }
    }
}
