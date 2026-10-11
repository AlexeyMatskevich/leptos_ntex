//! What the adapter does before it runs application code: the installation
//! of `NtexExecutor` on `any_spawner`, and the start of application work that
//! does not arrive through a route.

use crate::owner::OwnerContextFuture;
use crate::server_fn::NtexExecutor;
use std::future::Future;
use std::sync::OnceLock;

/// Which executor `any_spawner` runs after [`install`] tried to install
/// `NtexExecutor`.
enum Installed {
    /// `NtexExecutor`, installed by this crate.
    Ours,
    /// An executor installed outside [`install`].
    Foreign,
}

/// Outcome of the one installation attempt made by [`install`].
static EXECUTOR: OnceLock<Installed> = OnceLock::new();

/// Makes at most one attempt per process to install `NtexExecutor` on
/// `any_spawner` and returns the outcome of that attempt on every call.
///
/// The outcome is kept in [`EXECUTOR`]. Once it is known, it is read with
/// [`OnceLock::get`], which never blocks. Which caller runs the attempt is
/// decided by [`OnceLock::get_or_init`].
pub(crate) fn install() -> Result<(), any_spawner::ExecutorError> {
    let installed = EXECUTOR.get().unwrap_or_else(|| {
        EXECUTOR.get_or_init(
            || match any_spawner::Executor::init_custom_executor(NtexExecutor) {
                Ok(()) => Installed::Ours,
                Err(any_spawner::ExecutorError::AlreadySet) => Installed::Foreign,
            },
        )
    });
    match installed {
        Installed::Ours => Ok(()),
        Installed::Foreign => Err(any_spawner::ExecutorError::AlreadySet),
    }
}

/// The precondition of running application code in this process: the
/// executor, installed by [`install`]. Warns once per process when
/// `any_spawner` reports that another executor was installed first.
pub(crate) fn process() {
    static FOREIGN_EXECUTOR: crate::diag::ReportOnce = crate::diag::ReportOnce::new();
    if let Err(err) = install() {
        FOREIGN_EXECUTOR.report(crate::diag::Level::Warn, || {
            format!(
                "leptos_ntex_unofficial: an async executor was installed outside this \
                 adapter's initialization path via `any_spawner` (error: {err}). \
                 Leptos async tasks will use that installed executor. Call \
                 `leptos_ntex_unofficial::try_init_executor()` at startup to surface \
                 this error deterministically. See the `Request` wrapper docs for \
                 cross-thread-drop caveats."
            )
        });
    }
}

/// Starts application work that does not arrive through a route: calls
/// [`process`], then returns `work` wrapped so that the Owner that is
/// current when one of its polls or its drop begins is current again when
/// that poll or drop ends.
pub(crate) fn start<F: Future>(work: F) -> impl Future<Output = F::Output> {
    process();
    OwnerContextFuture::new(work)
}
