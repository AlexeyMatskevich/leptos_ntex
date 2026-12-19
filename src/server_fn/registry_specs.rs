use super::*;
use crate::checkpoint::{Key, Observed, watch};
use lets_expect::*;
use ntex::http::{
    Payload,
    body::{Body, ResponseBody},
};
use ntex::web::test;
use server_fn::error::ServerFnError;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

/// The path of the functions of the leaves.
const PATH: &str = "/registry_specs/taken";

/// The report of a function that another replaced at `POST` [`PATH`].
const REPORT: &str = "two server functions are registered at POST /registry_specs/taken; the one registered last serves it";

/// The leaves watch the reports of [`PATH`], which they share, so each holds
/// this lock while it watches.
static SERIAL: Mutex<()> = Mutex::new(());

/// What each [`Posted`] answers, by its `N`.
const NAMES: [&str; 4] = [
    "declared first",
    "declared second",
    "registered first",
    "registered second",
];

/// A server function at [`PATH`] that takes `POST` and answers `NAMES[N]`.
#[derive(Clone, server_fn::serde::Serialize, server_fn::serde::Deserialize)]
#[serde(crate = "server_fn::serde")]
struct Posted<const N: usize> {}

impl<const N: usize> ServerFn for Posted<N> {
    const PATH: &'static str = PATH;
    type Client = server_fn::client::browser::BrowserClient;
    type Server = crate::NtexServerFnBackend;
    type Protocol = server_fn::Http<server_fn::codec::PostUrl, server_fn::codec::Json>;
    type Output = String;
    type Error = ServerFnError;
    type InputStreamError = ServerFnError;
    type OutputStreamError = ServerFnError;

    async fn run_body(self) -> Result<String, ServerFnError> {
        Ok(NAMES[N].to_owned())
    }
}

/// A server function at [`PATH`] that takes `GET`.
#[derive(Clone, server_fn::serde::Serialize, server_fn::serde::Deserialize)]
#[serde(crate = "server_fn::serde")]
struct Got {}

impl ServerFn for Got {
    const PATH: &'static str = PATH;
    type Client = server_fn::client::browser::BrowserClient;
    type Server = crate::NtexServerFnBackend;
    type Protocol = server_fn::Http<server_fn::codec::GetUrl, server_fn::codec::Json>;
    type Output = String;
    type Error = ServerFnError;
    type InputStreamError = ServerFnError;
    type OutputStreamError = ServerFnError;

    async fn run_body(self) -> Result<String, ServerFnError> {
        Ok("takes GET".to_owned())
    }
}

/// A function of a leaf: an entry of the pass over the `inventory`
/// registry, or a type that the leaf registers.
#[derive(Clone, Copy, Debug)]
enum Fixture {
    DeclaredFirst,
    DeclaredSecond,
    RegisteredFirst,
    RegisteredSecond,
    TakesGet,
}

impl Fixture {
    /// The entry of the function, as `inventory` holds it.
    fn entry(self) -> Function {
        fn posted<const N: usize>() -> Function {
            ServerFnTraitObj::new::<Posted<N>>(|req| Box::pin(Posted::<N>::run_on_server(req)))
        }
        match self {
            Self::DeclaredFirst => posted::<0>(),
            Self::DeclaredSecond => posted::<1>(),
            Self::RegisteredFirst => posted::<2>(),
            Self::RegisteredSecond => posted::<3>(),
            Self::TakesGet => ServerFnTraitObj::new::<Got>(|req| Box::pin(Got::run_on_server(req))),
        }
    }

    /// Registers the type of the function in `registry`.
    fn register_in(self, registry: &Registry) {
        match self {
            Self::DeclaredFirst => registry.register::<Posted<0>>(),
            Self::DeclaredSecond => registry.register::<Posted<1>>(),
            Self::RegisteredFirst => registry.register::<Posted<2>>(),
            Self::RegisteredSecond => registry.register::<Posted<3>>(),
            Self::TakesGet => registry.register::<Got>(),
        }
    }
}

/// What a registry serves at [`PATH`], and what it reported.
#[derive(Debug, PartialEq)]
struct Outcome {
    /// The body of the answer of the function of `POST`.
    post: Option<String>,
    /// The body of the answer of the function of `GET`.
    get: Option<String>,
    /// The reports of [`PATH`], in order.
    reports: Vec<String>,
}

/// What a registry collected from `declared` serves after the registration
/// of each of `registered`, in order.
fn outcome(declared: &[Fixture], registered: &[Fixture]) -> Outcome {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let reports = watch(Observed::ServerFnDisplaced, Key::path(Path::new(PATH)));
    let collected = Collected::of(declared.iter().map(|fixture| fixture.entry()));
    let registry = collected.registry();
    for fixture in registered {
        fixture.register_in(registry);
    }
    Outcome {
        post: answer(registry.lookup(PATH, &HttpMethod::POST), HttpMethod::POST),
        get: answer(registry.lookup(PATH, &HttpMethod::GET), HttpMethod::GET),
        reports: reports.notes(),
    }
}

/// The reports of [`PATH`] around the pass over two declarations of `POST`
/// [`PATH`].
#[derive(Debug, PartialEq)]
struct ReportsByAccess {
    /// The reports after the pass.
    after_the_pass: Vec<String>,
    /// The reports after the first access to the registry.
    after_the_first_access: Vec<String>,
    /// The reports after the second access to the registry.
    after_the_second_access: Vec<String>,
}

/// The reports of [`PATH`] after the pass over two declarations of `POST`
/// [`PATH`], after the first access to its registry, and after the second.
fn reports_by_access() -> ReportsByAccess {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let reports = watch(Observed::ServerFnDisplaced, Key::path(Path::new(PATH)));
    let collected = Collected::of([
        Fixture::DeclaredFirst.entry(),
        Fixture::DeclaredSecond.entry(),
    ]);
    let collecting = reports.notes();
    collected.registry();
    let first = reports.notes();
    collected.registry();
    ReportsByAccess {
        after_the_pass: collecting,
        after_the_first_access: first,
        after_the_second_access: reports.notes(),
    }
}

/// The body of the answer of `function` to a request of `method` without a
/// body.
fn answer(function: Option<Function>, method: HttpMethod) -> Option<String> {
    let function = function?;
    Some(crate::tests::support::runtime::run(move || async move {
        let req = test::TestRequest::with_uri(PATH)
            .method(method)
            .to_http_request();
        let response = function
            .handler(NtexRequest::from((req, Payload::None)))
            .await
            .take();
        match response.body() {
            ResponseBody::Body(Body::Bytes(bytes)) | ResponseBody::Other(Body::Bytes(bytes)) => {
                String::from_utf8_lossy(bytes).into_owned()
            }
            _ => panic!("a server function of this file answers with bytes"),
        }
    }))
}

/// Whether the `inventory` registry that the adapter reads is the one of
/// server functions of any request and response types.
fn one_inventory_registry_for_all_types() -> bool {
    use server_fn::inventory::Collect;
    std::ptr::eq(
        <Function as Collect>::registry(),
        <ServerFnTraitObj<(), ()> as Collect>::registry(),
    )
}

lets_expect! {
    expect(outcome(declared, registered)) as the_functions_of_one_path_and_method {
        let declared: &[Fixture] = &[Fixture::DeclaredFirst];
        let registered: &[Fixture] = &[];

        to are_served_by_the_one_declaration_without_a_report {
            equal(Outcome { post: Some(r#""declared first""#.to_owned()), get: None, reports: vec![] })
        }

        when two_declarations_take_them {
            let declared: &[Fixture] = &[Fixture::DeclaredFirst, Fixture::DeclaredSecond];
            to are_served_by_the_later_with_one_report {
                equal(Outcome { post: Some(r#""declared second""#.to_owned()), get: None, reports: vec![REPORT.to_owned()] })
            }

            when they_come_in_the_other_order {
                let declared: &[Fixture] = &[Fixture::DeclaredSecond, Fixture::DeclaredFirst];
                to are_served_by_the_later_with_one_report {
                    equal(Outcome { post: Some(r#""declared first""#.to_owned()), get: None, reports: vec![REPORT.to_owned()] })
                }
            }

            when the_first_comes_again_after_the_second {
                let declared: &[Fixture] = &[Fixture::DeclaredFirst, Fixture::DeclaredSecond, Fixture::DeclaredFirst];
                to are_served_by_the_last_with_a_report_of_each_replacement {
                    equal(Outcome { post: Some(r#""declared first""#.to_owned()), get: None, reports: vec![REPORT.to_owned(), REPORT.to_owned()] })
                }
            }

            when two_types_are_registered_after_them {
                let registered: &[Fixture] = &[Fixture::RegisteredFirst, Fixture::RegisteredSecond];
                to are_served_by_the_last_type_with_a_report_of_the_declarations_and_one_of_the_types {
                    equal(Outcome { post: Some(r#""registered second""#.to_owned()), get: None, reports: vec![REPORT.to_owned(), REPORT.to_owned()] })
                }
            }
        }

        when a_type_is_registered_over_the_declaration {
            let registered: &[Fixture] = &[Fixture::RegisteredFirst];
            to are_served_by_the_type_without_a_report {
                equal(Outcome { post: Some(r#""registered first""#.to_owned()), get: None, reports: vec![] })
            }

            when another_type_is_registered_after_it {
                let registered: &[Fixture] = &[Fixture::RegisteredFirst, Fixture::RegisteredSecond];
                to are_served_by_the_later_type_with_one_report {
                    equal(Outcome { post: Some(r#""registered second""#.to_owned()), get: None, reports: vec![REPORT.to_owned()] })
                }
            }
        }

        when nothing_declares_them {
            let declared: &[Fixture] = &[];

            when one_type_is_registered_twice {
                let registered: &[Fixture] = &[Fixture::RegisteredFirst, Fixture::RegisteredFirst];
                to are_served_by_the_type_without_a_report {
                    equal(Outcome { post: Some(r#""registered first""#.to_owned()), get: None, reports: vec![] })
                }
            }

            when two_types_are_registered {
                let registered: &[Fixture] = &[Fixture::RegisteredFirst, Fixture::RegisteredSecond];
                to are_served_by_the_later_type_with_one_report {
                    equal(Outcome { post: Some(r#""registered second""#.to_owned()), get: None, reports: vec![REPORT.to_owned()] })
                }

                when the_first_type_is_registered_again {
                    let registered: &[Fixture] = &[Fixture::RegisteredFirst, Fixture::RegisteredSecond, Fixture::RegisteredFirst];
                    to are_served_by_the_first_type_with_a_report_of_each_replacement {
                        equal(Outcome { post: Some(r#""registered first""#.to_owned()), get: None, reports: vec![REPORT.to_owned(), REPORT.to_owned()] })
                    }
                }
            }
        }

        when a_declaration_takes_another_method_at_the_path {
            let declared: &[Fixture] = &[Fixture::DeclaredFirst, Fixture::TakesGet];
            to are_served_beside_it_without_a_report {
                equal(Outcome { post: Some(r#""declared first""#.to_owned()), get: Some(r#""takes GET""#.to_owned()), reports: vec![] })
            }
        }
    }

    expect(reports_by_access()) as the_replacements_of_the_pass_over_the_inventory_registry {
        to are_reported_once_at_the_first_access_after_the_pass {
            equal(ReportsByAccess { after_the_pass: vec![], after_the_first_access: vec![REPORT.to_owned()], after_the_second_access: vec![REPORT.to_owned()] })
        }
    }

    expect(one_inventory_registry_for_all_types()) as the_inventory_registry_of_server_functions {
        to is_one_for_all_request_and_response_types { be_true }
    }
}

#[cfg(all(test, feature = "tracing"))]
use under_tracing::{Point, free_at_each_report};

#[cfg(all(test, feature = "tracing"))]
mod under_tracing {
    use super::{Collected, Fixture, PoisonError, SERIAL};
    use std::sync::{Arc, Mutex};

    /// A place where a registry reports a replacement.
    #[derive(Clone, Copy, Debug)]
    pub(super) enum Point {
        /// The first access to the registry after the pass over two
        /// declarations of one path and method.
        PassOverTheInventoryRegistry,
        /// The registration of a second type at the path and method of a
        /// first.
        RegistrationOfAnotherType,
    }

    /// A subscriber that records, at each event, whether the locks of
    /// `collected` are free; it only tries them, so a held lock gives `false`
    /// and not a deadlock.
    struct Probing {
        collected: Arc<Collected>,
        free: Arc<Mutex<Vec<bool>>>,
    }

    impl tracing::Subscriber for Probing {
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
        fn event(&self, _: &tracing::Event<'_>) {
            let free = self.collected.displaced.try_lock().is_ok()
                && self.collected.registry.0.try_write().is_ok();
            self.free.lock().unwrap().push(free);
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    /// Whether the locks of the registry are free at each report of `point`.
    pub(super) fn free_at_each_report(point: Point) -> Vec<bool> {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let declared = match point {
            Point::PassOverTheInventoryRegistry => {
                vec![
                    Fixture::DeclaredFirst.entry(),
                    Fixture::DeclaredSecond.entry(),
                ]
            }
            Point::RegistrationOfAnotherType => vec![],
        };
        let collected = Arc::new(Collected::of(declared));
        let free = Arc::new(Mutex::new(Vec::new()));
        let probing = Probing {
            collected: Arc::clone(&collected),
            free: Arc::clone(&free),
        };
        {
            let _default = crate::tests::tracing_default::subscribed(probing);
            let registry = collected.registry();
            if let Point::RegistrationOfAnotherType = point {
                Fixture::RegisteredFirst.register_in(registry);
                Fixture::RegisteredSecond.register_in(registry);
            }
        }
        std::mem::take(&mut *free.lock().unwrap())
    }
}

#[cfg(all(test, feature = "tracing"))]
lets_expect! {
    expect(free_at_each_report(point)) as the_locks_of_a_registry_at_a_report_of_a_replacement {
        when it_reports_the_pass_over_the_inventory_registry {
            let point = Point::PassOverTheInventoryRegistry;
            to are_free_at_its_one_report { equal(vec![true]) }
        }

        when it_reports_the_registration_of_another_type {
            let point = Point::RegistrationOfAnotherType;
            to are_free_at_its_one_report { equal(vec![true]) }
        }
    }
}

/// The runs of the body of [`Unreached`].
static UNREACHED_RUNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A server function at `/registry_specs/unreached` that takes `POST` and
/// counts the runs of its body in [`UNREACHED_RUNS`].
#[derive(Clone, server_fn::serde::Serialize, server_fn::serde::Deserialize)]
#[serde(crate = "server_fn::serde")]
struct Unreached {}

impl ServerFn for Unreached {
    const PATH: &'static str = "/registry_specs/unreached";
    type Client = server_fn::client::browser::BrowserClient;
    type Server = crate::NtexServerFnBackend;
    type Protocol = server_fn::Http<server_fn::codec::PostUrl, server_fn::codec::Json>;
    type Output = ();
    type Error = ServerFnError;
    type InputStreamError = ServerFnError;
    type OutputStreamError = ServerFnError;

    async fn run_body(self) -> Result<(), ServerFnError> {
        UNREACHED_RUNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

/// What the response of the service of `get_server_fn_service` for
/// [`Unreached`] gives to `try_take`, or `panicked`, for a request created
/// on another thread; and the runs of the body of the function.
fn served_a_request_of_another_thread() -> (String, usize) {
    crate::register_explicit::<Unreached>();
    let request = std::thread::spawn(|| {
        let _scope = crate::RequestScope::new();
        let (req, payload, ()) = test::TestRequest::with_uri(Unreached::PATH)
            .method(HttpMethod::POST)
            .to_http_parts();
        NtexRequest::try_new(req, payload).expect("a request scope is open")
    })
    .join()
    .expect("the other thread returns the request");
    let mut service = crate::get_server_fn_service(Unreached::PATH, &HttpMethod::POST)
        .expect("the function is registered");
    let taken = crate::tests::support::panics::quiet(|| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            futures::executor::block_on(service.run(request))
                .try_take()
                .map(|response| response.status().as_u16())
        }))
    });
    let taken = taken.map_or_else(|_| "panicked".to_owned(), |taken| format!("{taken:?}"));
    (
        taken,
        UNREACHED_RUNS.load(std::sync::atomic::Ordering::SeqCst),
    )
}

/// What the response of the service of `get_server_fn_service` for
/// [`Unreached`] gives to `try_take`, for a request created in an open scope
/// with a `Content-Length` that `u64::from_str` does not read, when the
/// service is run under a scope opened after it and that scope closes before
/// the future of the service is polled; and the runs of the body of the
/// function.
fn refused_under_a_scope_that_closes_before_the_poll() -> (String, usize) {
    crate::register_explicit::<Unreached>();
    let _scope = crate::RequestScope::new();
    let (req, payload, ()) = test::TestRequest::with_uri(Unreached::PATH)
        .method(HttpMethod::POST)
        .header("content-length", "abc")
        .to_http_parts();
    let request = NtexRequest::try_new(req, payload).expect("a request scope is open");
    let mut service = crate::get_server_fn_service(Unreached::PATH, &HttpMethod::POST)
        .expect("the function is registered");
    let nested = crate::RequestScope::new();
    let future = service.run(request);
    drop(nested);
    let taken = futures::executor::block_on(future)
        .try_take()
        .map(|response| response.status().as_u16());
    (
        format!("{taken:?}"),
        UNREACHED_RUNS.load(std::sync::atomic::Ordering::SeqCst),
    )
}

lets_expect! {
    expect(served_a_request_of_another_thread()) as the_service_of_a_function_for_a_request_created_on_another_thread {
        to returns_an_unavailable_response_without_running_the_function {
            equal(("Err(WrongThread)".to_owned(), 0))
        }
    }
    expect(refused_under_a_scope_that_closes_before_the_poll()) as the_service_of_a_function_for_a_request_whose_declared_length_it_refuses_under_a_nested_scope {
        to returns_the_refusal_in_the_scope_of_the_request_without_running_the_function {
            equal(("Ok(413)".to_owned(), 0))
        }
    }
}
