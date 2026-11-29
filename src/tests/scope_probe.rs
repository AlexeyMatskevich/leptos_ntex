//! A value whose destructor reports whether it ran in the reactive scope
//! of the request that made it.

use leptos::{
    context::use_context,
    reactive::{owner::StoredValue, traits::GetValue},
};

/// What the destructor of a [`ScopeProbe`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Destroyed {
    /// Whether `use_context` gave, in the destructor, the context value that
    /// the probe was made for.
    pub(crate) context_visible: bool,
    /// Whether the value that the probe stored when it was made was still
    /// readable in the destructor: the Owner that was current then had not
    /// been cleaned up.
    pub(crate) stored_value_readable: bool,
}

impl Destroyed {
    /// Both hold: the probe was destroyed in the reactive scope of its
    /// request.
    pub(crate) const IN_ITS_SCOPE: Self = Self {
        context_visible: true,
        stored_value_readable: true,
    };
}

/// A value that reports, once, what its destructor found as [`Destroyed`].
pub(crate) struct ScopeProbe {
    stored: StoredValue<()>,
    context: Box<dyn Fn() -> bool + Send>,
    report: Option<Box<dyn FnOnce(Destroyed) + Send>>,
}

impl ScopeProbe {
    /// A probe made under the current Owner, which stores a value there and
    /// whose destructor looks up a context value of type `C`;
    /// `is_of_the_request` tells the context value of the request from
    /// another value of its type, and `report` gets what the destructor
    /// found.
    pub(crate) fn of<C: Clone + 'static>(
        is_of_the_request: impl Fn(&C) -> bool + Send + 'static,
        report: impl FnOnce(Destroyed) + Send + 'static,
    ) -> Self {
        Self {
            stored: StoredValue::new(()),
            context: Box::new(move || {
                use_context::<C>().is_some_and(|seen| is_of_the_request(&seen))
            }),
            report: Some(Box::new(report)),
        }
    }
}

impl Drop for ScopeProbe {
    fn drop(&mut self) {
        let destroyed = Destroyed {
            context_visible: (self.context)(),
            stored_value_readable: self.stored.try_get_value().is_some(),
        };
        if let Some(report) = self.report.take() {
            report(destroyed);
        }
    }
}
