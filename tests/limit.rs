//! The in-memory limiter: a full bucket at once, a refill over time, and a
//! limit that returns a 429.

use std::time::Duration;

use xenon_live::{
    ApiError,
    limit::{Bucket, Limiter, Rate},
};

/// One token a second, two at once.
fn rate() -> Rate {
    Rate { burst: 2.0, per_minute: 60.0 }
}

#[test]
fn a_burst_up_to_the_burst_size_is_taken_and_more_is_refused() {
    let spent = Rate { burst: 2.0, per_minute: 0.0 }; // nothing refills
    let mut bucket = Bucket::full(spent);
    assert!(bucket.take(spent));
    assert!(bucket.take(spent));
    assert!(!bucket.take(spent));
}

#[test]
fn a_take_refills_by_the_time_passed() {
    let rate = rate();
    let mut bucket = Bucket::full(rate);
    assert!(bucket.take(rate));
    assert!(bucket.take(rate));
    assert!(!bucket.take(rate)); // empty
    thread_sleep(Duration::from_millis(1200)); // ~1.2 tokens back
    assert!(bucket.take(rate), "the refill gives one more token");
}

#[test]
fn a_refill_never_exceeds_the_burst() {
    let rate = rate();
    let mut bucket = Bucket::full(rate);
    for _ in 0..5 {
        thread_sleep(Duration::from_millis(1050));
        assert!(bucket.take(rate), "one token is ready a second later");
    }
}

#[test]
fn a_limiter_answers_ok_or_too_many_per_address() {
    let limiter: Limiter<&str> = Limiter::new(Rate { burst: 2.0, per_minute: 0.0 });
    assert!(limiter.take("a").is_ok());
    assert!(limiter.take("a").is_ok());
    assert_eq!(limiter.take("a").unwrap_err().status.as_u16(), 429);
    assert!(limiter.take("b").is_ok(), "another address has its own bucket");
}

#[test]
fn a_refused_answer_carries_the_rate_limited_code() {
    let limiter: Limiter<&str> = Limiter::new(Rate { burst: 1.0, per_minute: 0.0 });
    limiter.take("a").unwrap();
    let error = limiter.take("a").unwrap_err();
    assert_eq!(error.code, "rate_limited");
}

#[test]
fn forget_drops_what_is_full_again_and_keeps_the_rest() {
    let limiter: Limiter<u8> = Limiter::new(Rate { burst: 2.0, per_minute: 0.0 });
    limiter.take(1u8).unwrap();
    limiter.take(1u8).unwrap();
    limiter.take(1u8).unwrap_err(); // 1 is spent, 2 is whole
    limiter.forget();
    assert!(limiter.take(2u8).is_ok(), "2 was whole, so it was forgotten: it starts over");
    assert!(limiter.take(2u8).is_ok(), "2 is as full as it ever was");
    assert!(limiter.take(2u8).is_err());
}

#[test]
fn the_too_many_refusal_is_the_rate_limited_code() {
    let error = ApiError::too_many();
    assert_eq!(error.code, "rate_limited");
    assert_eq!(error.status.as_u16(), 429);
}

fn thread_sleep(d: Duration) {
    std::thread::sleep(d);
}
