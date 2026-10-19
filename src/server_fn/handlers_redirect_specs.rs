//! What [`settle_form_redirect`] leaves of a response on which
//! `Res::redirect` of `NtexServerResponse` was called: by the status of the
//! response before the first call, the number of calls, and whether the
//! target of the last call has the origin of the request.

use super::*;
use lets_expect::lets_expect;
use server_fn::response::Res;

/// A target with the origin of the request of [`settled`].
const OWN: &str = "/next";

/// A target with another origin than the request of [`settled`].
const FOREIGN: &str = "http://other.test/next";

/// The status and the `Location` of a response with the status `status`
/// once `Res::redirect` was called on it with each of `targets`, in this
/// order, and [`settle_form_redirect`] settled it for a request to
/// `http://example.test`.
fn settled(status: u16, targets: &[&str]) -> (u16, Option<String>) {
    let mut response = NtexServerResponse::from(
        HttpResponse::build(ntex::http::StatusCode::from_u16(status).unwrap()).finish(),
    );
    for target in targets {
        response.redirect(target);
    }
    let request = ntex::web::test::TestRequest::with_uri("/api/f")
        .header("host", "example.test")
        .to_http_request();
    settle_form_redirect(&mut response, &request);
    let response = response.take();
    let location = response
        .headers()
        .get(header::LOCATION)
        .map(|value| value.to_str().unwrap().to_owned());
    (response.status().as_u16(), location)
}

lets_expect! {
    expect(settled(status, targets)) as a_redirect_settled_by_the_service_of_a_server_function {
        let status = 500;
        let targets: &[&str] = &[FOREIGN];

        to gives_back_the_status_before_the_redirect_without_a_location { equal((500, None)) }
        when the_target_has_the_origin_of_the_request {
            let targets: &[&str] = &[OWN];
            to keeps_the_redirect { equal((302, Some(OWN.to_owned()))) }
        }
        when it_was_redirected_twice {
            let targets: &[&str] = &[OWN, FOREIGN];
            to gives_back_the_status_before_the_first_redirect_without_a_location { equal((500, None)) }
            when the_last_target_has_the_origin_of_the_request {
                let targets: &[&str] = &[FOREIGN, OWN];
                to keeps_the_last_redirect { equal((302, Some(OWN.to_owned()))) }
            }
        }
        when the_response_had_a_success_status {
            let status = 200;
            to gives_back_the_status_before_the_redirect_without_a_location { equal((200, None)) }
            when it_was_redirected_twice {
                let targets: &[&str] = &[OWN, FOREIGN];
                to gives_back_the_status_before_the_first_redirect_without_a_location { equal((200, None)) }
            }
        }
    }
}
