//! The time that `since_the_epoch` gives the seconds and the nanoseconds of
//! a time field of a Unix file status, by the sign of the seconds, the range
//! of the nanoseconds and whether `SystemTime` holds the time.

use super::*;
use lets_expect::lets_expect;
use std::time::{Duration, UNIX_EPOCH};

lets_expect! {
    expect(since_the_epoch(seconds, nanos)) as the_time_of_a_status_field {
        let seconds = 1_000_000_000_i64;
        let nanos = 5_i64;
        to is_that_long_after_the_epoch { equal(Some(UNIX_EPOCH + Duration::new(1_000_000_000, 5))) }
        when the_seconds_are_zero {
            let seconds = 0_i64;
            let nanos = 0_i64;
            to is_the_epoch { equal(Some(UNIX_EPOCH)) }
        }
        when the_seconds_are_negative {
            let seconds = -1_000_000_000_i64;
            let nanos = 0_i64;
            to is_that_long_before_the_epoch { equal(Some(UNIX_EPOCH - Duration::from_secs(1_000_000_000))) }
            when the_nanoseconds_are_positive {
                let seconds = -1_i64;
                let nanos = 500_000_000_i64;
                to counts_them_toward_the_epoch { equal(Some(UNIX_EPOCH - Duration::from_millis(500))) }
            }
        }
        when the_nanoseconds_are_negative {
            let nanos = -1_i64;
            to is_none { equal(None) }
        }
        when the_time_is_past_what_a_system_time_holds {
            let seconds = i64::MAX;
            let nanos = 1_000_000_000_i64;
            to is_none { equal(None) }
        }
    }
}
