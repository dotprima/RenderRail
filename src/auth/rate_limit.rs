use std::{
    collections::{HashMap, VecDeque},
    net::IpAddr,
    sync::Mutex,
    time::{Duration, Instant},
};

const WINDOW: Duration = Duration::from_secs(60);

pub struct LoginRateLimiter {
    max_per_minute: u32,
    entries: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
}

impl LoginRateLimiter {
    pub fn new(max_per_minute: u32) -> Self {
        Self {
            max_per_minute,
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn check_and_record(&self, ip: IpAddr) -> Result<(), u64> {
        let now = Instant::now();
        let mut map = self.entries.lock().expect("rate limiter mutex poisoned");
        let queue = map.entry(ip).or_default();

        while let Some(&front) = queue.front() {
            if now.duration_since(front) >= WINDOW {
                queue.pop_front();
            } else {
                break;
            }
        }

        if queue.len() >= self.max_per_minute as usize {
            let oldest = queue.front().copied().unwrap_or(now);
            let elapsed = now.duration_since(oldest);
            let retry_after = WINDOW.saturating_sub(elapsed).as_secs().max(1);
            return Err(retry_after);
        }

        queue.push_back(now);

        if map.len() > 256 {
            map.retain(|_, q| {
                q.back()
                    .map(|&t| now.duration_since(t) < WINDOW)
                    .unwrap_or(false)
            });
        }

        Ok(())
    }

    pub fn reset(&self, ip: IpAddr) {
        let mut map = self.entries.lock().expect("rate limiter mutex poisoned");
        map.remove(&ip);
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    #[test]
    fn blocks_after_limit_and_resets() {
        let limiter = LoginRateLimiter::new(2);
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);

        assert!(limiter.check_and_record(ip).is_ok());
        assert!(limiter.check_and_record(ip).is_ok());
        assert!(limiter.check_and_record(ip).is_err());

        limiter.reset(ip);
        assert!(limiter.check_and_record(ip).is_ok());
    }
}
