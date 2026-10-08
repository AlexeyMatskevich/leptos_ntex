//! The identity of request scopes and what is bound to them.

use super::*;
use lets_expect::*;
use std::sync::Mutex;

/// The request scopes open on the thread.
#[derive(Clone, Copy, Debug)]
enum Scopes {
    None,
    One,
    /// An outer scope and one opened inside it.
    Nested,
    /// The outer of two nested scopes closed first.
    NestedWhoseOuterClosed,
}

/// Which of the open scopes `executor_scope` names.
fn executor_scope_among(scopes: Scopes) -> Result<&'static str, RequestAccessError> {
    let mut outer = None;
    let mut inner = None;
    match scopes {
        Scopes::None => {}
        Scopes::One => outer = Some(RequestScope::new()),
        Scopes::Nested | Scopes::NestedWhoseOuterClosed => {
            outer = Some(RequestScope::new());
            inner = Some(RequestScope::new());
        }
    }
    if let Scopes::NestedWhoseOuterClosed = scopes {
        drop(outer.take());
    }
    let found = executor_scope()?;
    let id = |scope: &Option<RequestScope>| scope.as_ref().map(|scope| ScopeId(scope.registry.id));
    Ok(if Some(found) == id(&outer) {
        "outer"
    } else if Some(found) == id(&inner) {
        "inner"
    } else {
        "another"
    })
}

/// A bound value that records the scopes it was told about and how each
/// closed, and panics after recording when `panics` says so.
struct Recorder {
    told: Mutex<Vec<(ScopeId, ScopeEnd)>>,
    panics: bool,
}

impl Recorder {
    fn new(panics: bool) -> Arc<Self> {
        Arc::new(Self {
            told: Mutex::new(Vec::new()),
            panics,
        })
    }
}

impl ScopeBound for Recorder {
    fn scope_closed(&self, scope: ScopeId, end: ScopeEnd) {
        self.told.lock().unwrap().push((scope, end));
        if self.panics {
            // Unwinds without the panic hook, so that the output of a run
            // shows only the panics a specification does not expect.
            std::panic::resume_unwind(Box::new("a bound value panics"));
        }
    }
}

fn weak(recorder: &Arc<Recorder>) -> SyncWeak<dyn ScopeBound> {
    Arc::downgrade(recorder) as SyncWeak<Recorder>
}

/// How a value is bound before its scope closes.
#[derive(Clone, Copy, Debug)]
enum Binding {
    Once,
    Twice,
    /// To a scope opened inside the one that closes.
    ToANestedScope,
    /// After a value whose `scope_closed` panics.
    AfterAPanickingValue,
}

/// What a bound value saw when the outer of its thread's scopes closed.
#[derive(Debug, PartialEq)]
struct Told {
    /// How many times the value was told.
    times: usize,
    /// Each time named the scope it was bound to.
    named_its_scope: bool,
    /// Closing the scope panicked.
    panicked: bool,
}

fn told_when_the_scope_closes(binding: Binding) -> Told {
    let outer = RequestScope::new();
    let inner = RequestScope::new();
    let recorder = Recorder::new(false);
    let panicking = Recorder::new(true);
    let scope = match binding {
        Binding::ToANestedScope => ScopeId(inner.registry.id),
        Binding::Once | Binding::Twice | Binding::AfterAPanickingValue => {
            ScopeId(outer.registry.id)
        }
    };
    if let Binding::AfterAPanickingValue = binding {
        bind_to_scope(scope, weak(&panicking)).unwrap();
    }
    bind_to_scope(scope, weak(&recorder)).unwrap();
    if let Binding::Twice = binding {
        bind_to_scope(scope, weak(&recorder)).unwrap();
    }
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(outer))).is_err();
    let told = recorder.told.lock().unwrap().clone();
    drop(inner);
    Told {
        times: told.len(),
        named_its_scope: told.iter().all(|(told, _)| *told == scope),
        panicked,
    }
}

/// How the scope a value is bound to closes.
#[derive(Clone, Copy, Debug)]
enum Closing {
    /// A scope opened by hand is dropped while its thread runs on.
    Dropped,
    /// A scope opened by hand is dropped while its thread unwinds.
    DroppedWhileUnwinding,
    /// The scope of `RequestRuntime`, whose System returns.
    RuntimeReturns,
    /// The scope of `RequestRuntime`, whose System's root future panics.
    RuntimePanics,
}

/// Unwinds without the panic hook, so that the output of a run shows only
/// the panics a specification does not expect.
fn unwinds() -> ! {
    std::panic::resume_unwind(Box::new("the thread unwinds"))
}

/// How a value bound to the scope that `closing` closes is told it closed.
fn end_told(closing: Closing) -> Vec<ScopeEnd> {
    let recorder = Recorder::new(false);
    let bind = {
        let recorder = recorder.clone();
        move || bind_to_scope(executor_scope().unwrap(), weak(&recorder)).unwrap()
    };
    match closing {
        Closing::Dropped => {
            let scope = RequestScope::new();
            bind();
            drop(scope);
        }
        Closing::DroppedWhileUnwinding => {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _scope = RequestScope::new();
                bind();
                unwinds();
            }));
        }
        Closing::RuntimeReturns | Closing::RuntimePanics => {
            let panics = matches!(closing, Closing::RuntimePanics);
            let _ = std::thread::spawn(move || {
                ntex::rt::System::new("scoped", RequestRuntime::new(ntex::rt::DefaultRuntime))
                    .block_on(async move {
                        bind();
                        if panics {
                            unwinds();
                        }
                    });
            })
            .join();
        }
    }
    recorder
        .told
        .lock()
        .unwrap()
        .iter()
        .map(|(_, end)| *end)
        .collect()
}

/// Binds a value to a scope that has closed.
fn bound_to_a_closed_scope() -> Result<(), RequestAccessError> {
    let scope = RequestScope::new();
    let id = ScopeId(scope.registry.id);
    drop(scope);
    bind_to_scope(id, weak(&Recorder::new(false)))
}

lets_expect! {
    expect(executor_scope_among(scopes)) as the_executor_scope {
        let scopes = Scopes::One;
        to is_the_open_scope { equal(Ok("outer")) }
        when no_scope_is_open {
            let scopes = Scopes::None;
            to is_missing { equal(Err(RequestAccessError::MissingScope)) }
        }
        when a_scope_is_open_inside_another {
            let scopes = Scopes::Nested;
            to is_the_outer_scope { equal(Ok("outer")) }
            when the_outer_scope_closed_first {
                let scopes = Scopes::NestedWhoseOuterClosed;
                to is_the_scope_still_open { equal(Ok("inner")) }
            }
        }
    }

    expect(told_when_the_scope_closes(binding)) as a_value_bound_to_a_scope {
        let binding = Binding::Once;
        to is_told_once_with_its_scope { equal(Told { times: 1, named_its_scope: true, panicked: false }) }
        when it_is_bound_twice {
            let binding = Binding::Twice;
            to is_told_once_with_its_scope { equal(Told { times: 1, named_its_scope: true, panicked: false }) }
        }
        when it_is_bound_to_a_nested_scope {
            let binding = Binding::ToANestedScope;
            to is_not_told_while_its_scope_stays_open { equal(Told { times: 0, named_its_scope: true, panicked: false }) }
        }
        when it_is_bound_after_a_value_that_panics {
            let binding = Binding::AfterAPanickingValue;
            to is_still_told_and_the_panic_leaves_the_close { equal(Told { times: 1, named_its_scope: true, panicked: true }) }
        }
    }

    expect(end_told(closing)) as a_value_bound_to_a_closing_scope {
        let closing = Closing::Dropped;
        to is_told_its_thread_returned { equal(vec![ScopeEnd::Returned]) }
        when the_scope_is_dropped_while_its_thread_unwinds {
            let closing = Closing::DroppedWhileUnwinding;
            to is_told_its_thread_unwound { equal(vec![ScopeEnd::Unwound]) }
        }
        when it_is_the_scope_of_a_request_runtime_whose_system_returns {
            let closing = Closing::RuntimeReturns;
            to is_told_its_thread_returned { equal(vec![ScopeEnd::Returned]) }
        }
        when it_is_the_scope_of_a_request_runtime_whose_root_future_panics {
            let closing = Closing::RuntimePanics;
            to is_told_its_thread_unwound { equal(vec![ScopeEnd::Unwound]) }
        }
    }

    expect(bound_to_a_closed_scope()) as binding_to_a_closed_scope {
        to is_refused { equal(Err(RequestAccessError::Closed)) }
    }
}
