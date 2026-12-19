//! The events that the conversion of route path segments to the patterns of
//! ntex-router emits.

use super::{IntoRouteListing, Method, NtexPattern, PathSegment, RouteListing, SsrMode};
use lets_expect::lets_expect;
use std::sync::{Arc, Mutex};

/// Records each event as `<LEVEL> <target>`.
struct Recording(Arc<Mutex<Vec<String>>>);

impl tracing::Subscriber for Recording {
    fn register_callsite(
        &self,
        _: &'static tracing::Metadata<'static>,
    ) -> tracing::subscriber::Interest {
        tracing::subscriber::Interest::always()
    }
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let metadata = event.metadata();
        self.0
            .lock()
            .unwrap()
            .push(format!("{} {}", metadata.level(), metadata.target()));
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// The events that `work` emits on this thread.
///
/// The recording is read through the shared vector rather than by taking
/// the vector out of its `Arc`: while another thread registers a callsite,
/// `tracing_core` briefly holds every registered dispatcher, this one
/// included.
fn recorded(work: impl FnOnce()) -> Vec<String> {
    let events = Arc::new(Mutex::new(Vec::new()));
    {
        let _default = crate::tests::tracing_default::subscribed(Recording(events.clone()));
        work();
    }
    std::mem::take(&mut *events.lock().unwrap())
}

/// The events that the conversion of `segments` emits on this thread.
fn events_of(segments: Vec<PathSegment>) -> Vec<String> {
    recorded(|| {
        let _ = NtexPattern::from_segments(&segments);
    })
}

/// The events that the listings of the route whose path is `segments` emit
/// on this thread.
fn listing_events_of(segments: Vec<PathSegment>) -> Vec<String> {
    recorded(|| {
        RouteListing::new(segments, SsrMode::default(), [Method::Get], []).into_route_listing();
    })
}

lets_expect! {
    expect(events_of(segments)) as the_events_of_the_patterns_of_the_segments {
        let segments = vec![
            PathSegment::Static("users".into()),
            PathSegment::Param("id".into()),
        ];

        to are_none {
            equal(Vec::<String>::new())
        }

        when an_optional_param_leaks_past_expansion {
            let segments = vec![
                PathSegment::Static("users".into()),
                PathSegment::OptionalParam("id".into()),
            ];
            to are_one_error_of_the_diagnostics_of_the_adapter {
                equal(vec!["ERROR leptos_ntex_unofficial::diag".to_owned()])
            }
        }
    }
}

lets_expect! {
    expect(listing_events_of(segments)) as the_events_of_the_listings_of_a_route {
        let segments = vec![
            PathSegment::Static("files".into()),
            PathSegment::Splat("rest".into()),
        ];

        to are_none {
            equal(Vec::<String>::new())
        }

        when a_static_segment_with_text_follows_the_wildcard {
            let segments = vec![
                PathSegment::Static("files".into()),
                PathSegment::Splat("rest".into()),
                PathSegment::Static("edit".into()),
            ];
            to are_one_warning_of_the_diagnostics_of_the_adapter {
                equal(vec!["WARN leptos_ntex_unofficial::diag".to_owned()])
            }
        }
        when an_optional_parameter_follows_the_wildcard {
            let segments = vec![
                PathSegment::Static("files".into()),
                PathSegment::Splat("rest".into()),
                PathSegment::OptionalParam("id".into()),
            ];
            to are_none {
                equal(Vec::<String>::new())
            }
        }
    }
}
