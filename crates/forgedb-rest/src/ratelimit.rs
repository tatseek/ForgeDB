//! A fixed-window rate limiter for the authentication routes.
//!
//! In-process and in-memory. That is honest about what ForgeDB is: a single
//! self-hosted process. It is not a defence against a distributed attack, and
//! it is not shared between replicas; it is there so that a password or token
//! cannot be guessed at machine speed from one address.
//!
//! Only the auth routes are limited. The data API is governed by policy, and
//! limiting it here would be a per-process guess at a capacity question.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long one window lasts.
const WINDOW: Duration = Duration::from_secs(60);

/// Entries kept before the oldest are dropped.
///
/// Bounds the memory one attacker can make the server spend by varying its
/// source address. Dropping an entry only forgives past attempts; it cannot
/// grant more than one window's worth of allowance.
const MAX_TRACKED: usize = 10_000;

#[derive(Debug, Clone, Copy)]
struct Window {
    started: Instant,
    count: u32,
}

/// Counts recent attempts per client address.
#[derive(Debug, Clone)]
pub struct RateLimiter {
    per_minute: u32,
    windows: Arc<Mutex<HashMap<IpAddr, Window>>>,
}

impl RateLimiter {
    /// Builds a limiter allowing `per_minute` requests from one address.
    ///
    /// Zero disables limiting, for tests and for deployments that limit in
    /// front of ForgeDB.
    pub fn new(per_minute: u32) -> Self {
        Self {
            per_minute,
            windows: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Records an attempt and reports whether it is within the allowance.
    pub fn check(&self, client: IpAddr) -> bool {
        if self.per_minute == 0 {
            return true;
        }

        let now = Instant::now();
        let Ok(mut windows) = self.windows.lock() else {
            // A poisoned mutex means a panic while holding it. Refusing is the
            // fail-closed answer, and the panic is reported elsewhere.
            tracing::error!("rate limiter state is poisoned; refusing the request");
            return false;
        };

        if windows.len() >= MAX_TRACKED {
            windows.retain(|_, window| now.duration_since(window.started) < WINDOW);
            if windows.len() >= MAX_TRACKED {
                windows.clear();
            }
        }

        let window = windows.entry(client).or_insert(Window {
            started: now,
            count: 0,
        });
        if now.duration_since(window.started) >= WINDOW {
            *window = Window {
                started: now,
                count: 0,
            };
        }
        window.count = window.count.saturating_add(1);
        window.count <= self.per_minute
    }
}
