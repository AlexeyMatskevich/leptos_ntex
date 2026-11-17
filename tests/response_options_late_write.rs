//! What the adapter reports when the application writes to the
//! `ResponseOptions` of a server function after the adapter took their
//! parts for its response.
//!
//! Each report is made once per process, so each case runs in a fresh child
//! process: the parent re-executes this binary with the role [`process_role`]
//! and the name of the case. In the child, the function of
//! [`KeepsItsOptions`], which `handle_server_fns` dispatches, keeps a handle
//! of its `ResponseOptions`; the child sends one request, and the writes of
//! [`write_twice_of_each_kind`] go to that handle before the function
//! returns or after its response arrived, as the case says. The child prints
//! the status of the answer, and the leaves read it and the lines of stderr.

mod support;

use leptos_ntex_unofficial as adapter;

use leptos::prelude::*;
use lets_expect::*;
use ntex::http::{
    Method as HttpMethod, StatusCode,
    header::{HeaderName, HeaderValue},
};
use ntex::web::{App, test};
use server_fn::ServerFn;
use std::sync::Mutex;
use support::process;

/// The line that the child writes to stderr for the first status written
/// late.
const STATUS_REPORTED: &str = "warning: leptos_ntex_unofficial: a status was set through \
     `ResponseOptions` after the adapter took its parts; the adapter does not apply it";

/// The line that the child writes to stderr for the first header field
/// written late.
const HEADER_REPORTED: &str = "warning: leptos_ntex_unofficial: a header field was set through \
     `ResponseOptions` after the adapter took its parts; the adapter does not apply it";

/// The line that the child writes to stderr for the first overwrite written
/// late.
const OVERWRITE_REPORTED: &str = "warning: leptos_ntex_unofficial: `ResponseOptions` was \
     overwritten after the adapter took its parts; the adapter does not apply it";

/// When the writes of a case go to the `ResponseOptions` of the function.
#[derive(Clone, Copy, Debug)]
enum When {
    /// In the function, before it returns.
    BeforeTheFunctionReturns,
    /// In the child, after the response arrived.
    AfterTheResponseArrived,
}

/// The `ResponseOptions` that the function of the last request kept.
static KEPT: Mutex<Option<adapter::ResponseOptions>> = Mutex::new(None);

/// Whether the function writes to its `ResponseOptions` before it returns.
static WRITES_IN_THE_FUNCTION: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Two writes of each kind to `options`: two statuses, an inserted and an
/// appended header field, and two overwrites, the last with the status `202`.
fn write_twice_of_each_kind(options: &adapter::ResponseOptions) {
    options.set_status(StatusCode::CREATED);
    options.set_status(StatusCode::ACCEPTED);
    options.insert_header(
        HeaderName::from_static("x-late"),
        HeaderValue::from_static("inserted"),
    );
    options.append_header(
        HeaderName::from_static("x-late"),
        HeaderValue::from_static("appended"),
    );
    options.overwrite(adapter::ResponseParts::default());
    options.overwrite(adapter::ResponseParts {
        status: Some(StatusCode::ACCEPTED),
        ..Default::default()
    });
}

#[server(name = KeepsItsOptions, prefix = "/late", endpoint = "keeps", server = adapter::NtexServerFnBackend)]
async fn keeps_its_options() -> Result<(), ServerFnError> {
    let options = expect_context::<adapter::ResponseOptions>();
    if WRITES_IN_THE_FUNCTION.load(std::sync::atomic::Ordering::SeqCst) {
        write_twice_of_each_kind(&options);
    }
    *KEPT.lock().unwrap() = Some(options);
    Ok(())
}

/// The status of the answer to one request of [`KeepsItsOptions`], with the
/// writes at `when`.
fn answer(when: When) -> u16 {
    WRITES_IN_THE_FUNCTION.store(
        matches!(when, When::BeforeTheFunctionReturns),
        std::sync::atomic::Ordering::SeqCst,
    );
    adapter::register_explicit::<KeepsItsOptions>();
    let options = LeptosOptions::builder()
        .output_name("response_options_late_write")
        .build();
    support::runtime::run(move || async move {
        let app = test::init_service(
            App::new()
                .with_config(ntex::web::WebAppConfig::new().set_value(options))
                .route("/late/{tail}*", adapter::handle_server_fns()),
        )
        .await;
        let request = test::TestRequest::with_uri(KeepsItsOptions::PATH)
            .method(HttpMethod::POST)
            .header("content-type", "application/x-www-form-urlencoded")
            .to_request();
        let response = test::call_service(&app, request).await;
        let status = response.status().as_u16();
        let _ = test::read_body(response).await;
        if matches!(when, When::AfterTheResponseArrived) {
            let kept = KEPT.lock().unwrap().take();
            write_twice_of_each_kind(&kept.expect("the function kept its options"));
        }
        status
    })
}

fn scenario(case: &str) {
    process::observed(match case {
        "before the function returns" => answer(When::BeforeTheFunctionReturns),
        "after the response arrived" => answer(When::AfterTheResponseArrived),
        _ => panic!("this spec has no case named {case}"),
    });
}

/// The role of a child process.
#[test]
fn process_role() {
    process::play(scenario);
}

lets_expect! {
    expect(process::fresh("process_role", case)) as two_writes_of_each_kind_to_the_options_of_a_server_function {
        let case = "before the function returns";

        to are_answered_with_the_status_of_the_last_overwrite { have(observation) equal("202".to_owned()) }
        to report_nothing { have(stderr_lines) equal(Vec::<String>::new()) }

        when they_go_to_the_options_after_the_response_arrived {
            let case = "after the response arrived";

            to report_the_first_write_of_each_kind_once {
                have(stderr_lines) equal(vec![
                    STATUS_REPORTED.to_owned(),
                    HEADER_REPORTED.to_owned(),
                    OVERWRITE_REPORTED.to_owned(),
                ])
            }
        }
    }
}
