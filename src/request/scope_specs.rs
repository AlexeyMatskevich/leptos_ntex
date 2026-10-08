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

/// A bound value that records the scopes it was told about, and panics
/// after recording when `panics` says so.
struct Recorder {
    told: Mutex<Vec<ScopeId>>,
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
    fn scope_closed(&self, scope: ScopeId) {
        self.told.lock().unwrap().push(scope);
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
        named_its_scope: told.iter().all(|told| *told == scope),
        panicked,
    }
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

    expect(bound_to_a_closed_scope()) as binding_to_a_closed_scope {
        to is_refused { equal(Err(RequestAccessError::Closed)) }
    }
}
