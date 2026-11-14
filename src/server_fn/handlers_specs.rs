//! How the handler of a server function answers once the chain of the
//! function returned, by the marks of the request and of the response of the
//! chain: [`Marks::tail`].
//!
//! The space: each value of the four marks, with `Key` standing for any
//! requirement and `WrongThread` for any reason why the response of the chain
//! is unavailable. Each leaf takes the marks that one precedence level fixes
//! and collects the tails of every value of the marks that it leaves open.

use super::*;
use lets_expect::lets_expect;

/// What the chain returned: a response, the answer to a panic, or an
/// unavailable response.
const CHAINED: [Chained; 3] = [
    Chained::Response,
    Chained::PanicAnswer,
    Chained::Unavailable(RequestAccessError::WrongThread),
];

/// Each value of [`Marks`], with [`Requirement::Key`] as the requirement
/// of a refused handshake.
fn every_marks() -> Vec<Marks> {
    let flags = [false, true];
    flags
        .into_iter()
        .flat_map(|detached| {
            CHAINED.into_iter().flat_map(move |response| {
                flags.into_iter().flat_map(move |overflow| {
                    [None, Some(Requirement::Key)]
                        .into_iter()
                        .map(move |requirement| Marks {
                            detached,
                            response,
                            overflow,
                            requirement,
                        })
                })
            })
        })
        .collect()
}

/// Whether the chain answered a panic.
fn panic_answer(marks: &Marks) -> bool {
    marks.response == Chained::PanicAnswer
}

/// The tails of the marks for which `holds` holds, each once, in the
/// order of their first occurrence.
fn tails_where(holds: fn(&Marks) -> bool) -> Vec<Tail> {
    let mut tails = Vec::new();
    for tail in every_marks().into_iter().filter(holds).map(Marks::tail) {
        if !tails.contains(&tail) {
            tails.push(tail);
        }
    }
    tails
}

lets_expect! {
    expect(tails_where(holds)) as the_answers_after_the_chain {
        when the_connection_is_detached {
            let holds: fn(&Marks) -> bool = |marks| marks.detached;
            to are_detached_whatever_else_is_marked { equal(vec![Tail::Detached]) }
        }
        when the_connection_is_not_detached {
            when the_chain_answered_a_panic {
                let holds: fn(&Marks) -> bool = |marks| !marks.detached && panic_answer(marks);
                to are_the_answer_to_the_panic_whatever_else_is_marked { equal(vec![Tail::PanicAnswer]) }
            }
            when the_chain_answered_no_panic {
                when the_body_overflowed {
                    let holds: fn(&Marks) -> bool =
                        |marks| !marks.detached && !panic_answer(marks) && marks.overflow;
                    to are_the_overflow_refusal_whatever_the_handshake { equal(vec![Tail::PayloadTooLarge]) }
                }
                when the_body_did_not_overflow {
                    when the_handshake_was_refused {
                        let holds: fn(&Marks) -> bool = |marks| {
                            !marks.detached
                                && !panic_answer(marks)
                                && !marks.overflow
                                && marks.requirement.is_some()
                        };
                        to are_the_refusal_of_its_requirement { equal(vec![Tail::Handshake(Requirement::Key)]) }
                    }
                    when no_handshake_was_refused {
                        when the_response_of_the_chain_is_unavailable {
                            let holds: fn(&Marks) -> bool = |marks| {
                                !marks.detached
                                    && !marks.overflow
                                    && marks.requirement.is_none()
                                    && matches!(marks.response, Chained::Unavailable(_))
                            };
                            to are_the_refusal_of_the_unavailable_response {
                                equal(vec![Tail::Unavailable(RequestAccessError::WrongThread)])
                            }
                        }
                        when the_chain_returned_a_response {
                            let holds: fn(&Marks) -> bool = |marks| {
                                !marks.detached
                                    && !marks.overflow
                                    && marks.requirement.is_none()
                                    && marks.response == Chained::Response
                            };
                            to are_the_response_of_the_chain { equal(vec![Tail::Chain]) }
                        }
                    }
                }
            }
        }
    }
}
