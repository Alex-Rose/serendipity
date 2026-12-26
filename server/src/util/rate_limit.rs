//! A small in-memory, per-IP fixed-window rate limiter. It's per process: run
//! several instances and each keeps its own counts.

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::Mutex,
    time::{Duration, Instant},
};

struct Window {
    count: u32,
    resets_at: Instant,
}

struct State {
    windows: HashMap<IpAddr, Window>,
    next_sweep: Instant,
}

pub struct RateLimiter {
    max: u32,
    window: Duration,
    state: Mutex<State>,
}

impl RateLimiter {
    /// Allows `max` hits per address in each `window`.
    pub fn new(max: u32, window: Duration) -> Self {
        let state = State { windows: HashMap::new(), next_sweep: Instant::now() + window };
        Self { max, window, state: Mutex::new(state) }
    }

    /// Counts a hit. Past the limit, returns how long until the window resets.
    pub fn hit(&self, ip: IpAddr) -> Result<(), Duration> {
        self.hit_at(ip, Instant::now())
    }

    // The clock is a parameter so tests don't have to sleep.
    fn hit_at(&self, ip: IpAddr, now: Instant) -> Result<(), Duration> {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        // Forget finished windows now and then, so the map can't grow forever.
        if state.next_sweep <= now {
            state.windows.retain(|_, window| window.resets_at > now);
            state.next_sweep = now + self.window;
        }
        let fresh = || Window { count: 0, resets_at: now + self.window };
        let window = state.windows.entry(ip).or_insert_with(fresh);
        if window.resets_at <= now {
            *window = fresh();
        }
        window.count = window.count.saturating_add(1);
        if window.count > self.max { Err(window.resets_at - now) } else { Ok(()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 1));
    const B: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 2));
    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn limits_each_address_until_its_window_resets() {
        let limiter = RateLimiter::new(2, MINUTE);
        let start = Instant::now();
        assert!(limiter.hit_at(A, start).is_ok());
        assert!(limiter.hit_at(A, start).is_ok());
        assert_eq!(limiter.hit_at(A, start + MINUTE / 2), Err(MINUTE / 2));
        assert!(limiter.hit_at(B, start).is_ok());
        assert!(limiter.hit_at(A, start + MINUTE).is_ok());
    }

    #[test]
    fn forgets_old_addresses() {
        let limiter = RateLimiter::new(2, MINUTE);
        let start = Instant::now();
        limiter.hit_at(A, start).unwrap();
        limiter.hit_at(B, start + MINUTE * 3).unwrap();
        assert_eq!(limiter.state.lock().unwrap().windows.len(), 1);
    }
}
