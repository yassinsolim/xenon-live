//! Rate limits, in memory only: an address is a key here for as long as its
//! bucket is not full again, and is written nowhere.

use std::{
    collections::HashMap,
    hash::Hash,
    sync::{Mutex, PoisonError},
    time::Instant,
};

use crate::ApiError;

/// `burst` at once, and `per_minute` over time.
#[derive(Clone, Copy, Debug)]
pub struct Rate {
    pub burst: f64,
    pub per_minute: f64,
}

/// One caller's allowance.
#[derive(Debug)]
pub struct Bucket {
    left: f64,
    at: Instant,
}

impl Bucket {
    pub fn full(rate: Rate) -> Self {
        Self { left: rate.burst, at: Instant::now() }
    }

    fn refill(&mut self, rate: Rate, now: Instant) {
        self.left = (self.left + (now - self.at).as_secs_f64() * rate.per_minute / 60.0).min(rate.burst);
        self.at = now;
    }

    pub fn take(&mut self, rate: Rate) -> bool {
        self.refill(rate, Instant::now());
        let allowed = self.left >= 1.0;
        if allowed {
            self.left -= 1.0;
        }
        allowed
    }
}

pub struct Limiter<K> {
    rate: Rate,
    buckets: Mutex<HashMap<K, Bucket>>,
}

impl<K: Eq + Hash> Limiter<K> {
    pub fn new(rate: Rate) -> Self {
        Self { rate, buckets: Mutex::default() }
    }

    pub fn take(&self, who: K) -> Result<(), ApiError> {
        let mut buckets = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        let allowed = buckets.entry(who).or_insert_with(|| Bucket::full(self.rate)).take(self.rate);
        if allowed { Ok(()) } else { Err(ApiError::too_many()) }
    }

    /// Forgets everyone whose allowance is whole again.
    pub fn forget(&self) {
        let now = Instant::now();
        self.buckets.lock().unwrap_or_else(PoisonError::into_inner).retain(|_, bucket| {
            bucket.refill(self.rate, now);
            bucket.left < self.rate.burst
        });
    }
}
