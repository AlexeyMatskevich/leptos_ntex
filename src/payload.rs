//! The destruction of the payload of a caught panic.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// The most payloads that one call of [`destroy`] destroys.
pub(crate) const DESTRUCTIONS: usize = 8;

/// Destroys `payload` and then the payload of each panic of such a
/// destruction, until a destructor returns or [`DESTRUCTIONS`] payloads are
/// destroyed; a payload that is left after that is forgotten without running
/// its destructor.
///
/// Each destruction runs inside a panic guard while the value that `around`
/// made for it is alive. `panicked` is called with the payload of each panic
/// of a destructor, after the value of `around` is dropped and before that
/// payload is destroyed the same way or forgotten.
pub(crate) fn destroy<G>(
    mut payload: Box<dyn Any + Send>,
    mut around: impl FnMut() -> G,
    mut panicked: impl FnMut(&(dyn Any + Send)),
) {
    for _ in 0..DESTRUCTIONS {
        let held = around();
        let ended = catch_unwind(AssertUnwindSafe(|| drop(payload)));
        drop(held);
        match ended {
            Ok(()) => return,
            Err(next) => {
                panicked(&*next);
                payload = next;
            }
        }
    }
    std::mem::forget(payload);
}
