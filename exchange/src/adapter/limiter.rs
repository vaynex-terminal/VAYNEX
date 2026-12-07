use reqwest::Response;
use std::time::{Duration, Instant};

pub trait RateLimiter: Send + Sync {
    /// Prepare for a request with given weight. Returns wait time if needed
    fn prepare_request(&mut self, weight: usize) -> Option<Duration>;

    /// Update the limiter with response data (e.g., rate limit headers)
    fn update_from_response(&mut self, response: &Response, weight: usize);

    /// Check if response indicates rate limiting and should exit
    fn should_exit_on_response(&self, response: &Response) -> bool;

    /// Background work (trade history pages) may use only `share` of the budget: how long
    /// to hold it back so the chart's own requests (candles, book) never wait.
    fn background_wait(&self, share: f32) -> Option<Duration> {
        let _ = share;
        None
    }
}

/// Limiter for a fixed window rate
pub struct FixedWindowBucket {
    max_tokens: usize,
    available_tokens: usize,
    last_refill: Instant,
    refill_rate: Duration,
}

impl FixedWindowBucket {
    pub fn new(max_tokens: usize, refill_rate: Duration) -> Self {
        Self {
            max_tokens,
            available_tokens: max_tokens,
            last_refill: Instant::now(),
            refill_rate,
        }
    }

    fn refill(&mut self) {
        // Binance's weight windows follow its server clock
        {
            let current_time = std::time::Duration::from_millis(crate::clock::now_ms());
            let now = Instant::now();
            let period_seconds = self.refill_rate.as_secs();
            let seconds_in_current_period = current_time.as_secs() % period_seconds;

            let elapsed = now.duration_since(self.last_refill);
            if elapsed >= self.refill_rate || seconds_in_current_period < 1 {
                self.available_tokens = self.max_tokens;
                self.last_refill = now;
            }
        }
    }

    pub fn calculate_wait_time(&mut self, tokens: usize) -> Option<Duration> {
        self.refill();

        if self.available_tokens >= tokens {
            self.available_tokens -= tokens;
            return None;
        }

        let wait_time = self
            .refill_rate
            .saturating_sub(Instant::now().duration_since(self.last_refill));
        Some(wait_time)
    }

    pub fn consume_tokens(&mut self, tokens: usize) {
        self.refill();
        self.available_tokens -= tokens.min(self.available_tokens);
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DynamicLimitReason {
    HeaderRate,
    FixedWindowRate,
}

/// Limiter that can be used when source reports the rate-limit usage
///
/// Can fallback to fixed window bucket
pub struct DynamicBucket {
    max_weight: usize,
    header_usage: Option<(u64, usize)>,
    refill_rate: Duration,
    fallback_bucket: FixedWindowBucket,
}

impl DynamicBucket {
    pub fn new(max_weight: usize, refill_rate: Duration) -> Self {
        Self {
            max_weight,
            header_usage: None,
            refill_rate,
            fallback_bucket: FixedWindowBucket::new(max_weight, refill_rate),
        }
    }

    pub fn update_weight(&mut self, new_weight: usize) {
        let now = Self::wall_seconds();
        let used = self
            .header_weight_at(now)
            .map_or(new_weight, |old| old.max(new_weight));
        self.header_usage = Some((self.window_at(now), used));
    }

    pub fn prepare_request(
        &mut self,
        weight: usize,
    ) -> (Option<Duration>, Option<DynamicLimitReason>) {
        let now = Self::wall_seconds();
        if let Some(used) = self.header_weight_at(now) {
            self.prepare_with_header_data(weight, used, now)
        } else {
            self.prepare_with_fallback(weight)
        }
    }

    /// Share (0..1) of the window's weight already used, from the last response header.
    pub fn used_share(&self) -> f32 {
        if self.max_weight == 0 {
            return 0.0;
        }
        self.header_weight_at(Self::wall_seconds()).unwrap_or(0) as f32 / self.max_weight as f32
    }

    fn wall_seconds() -> u64 {
        crate::clock::now_ms() / 1_000
    }

    fn window_at(&self, now: u64) -> u64 {
        now / self.refill_rate.as_secs().max(1)
    }

    fn header_weight_at(&self, now: u64) -> Option<usize> {
        let (window, weight) = self.header_usage?;
        (window == self.window_at(now)).then_some(weight)
    }

    /// Time until the current weight window resets.
    pub fn until_window_reset(&self) -> Duration {
        let period = self.refill_rate.as_secs().max(1);
        Duration::from_secs(period - Self::wall_seconds() % period)
            .saturating_add(Duration::from_millis(300))
    }

    fn prepare_with_header_data(
        &self,
        weight: usize,
        used: usize,
        now: u64,
    ) -> (Option<Duration>, Option<DynamicLimitReason>) {
        let available = self.max_weight.saturating_sub(used);

        if available >= weight {
            return (None, None);
        }

        let period_seconds = self.refill_rate.as_secs().max(1);
        let seconds_in_period = now % period_seconds;
        let wait_time = Duration::from_secs(period_seconds - seconds_in_period)
            .saturating_add(Duration::from_millis(500));

        (Some(wait_time), Some(DynamicLimitReason::HeaderRate))
    }

    fn prepare_with_fallback(
        &mut self,
        weight: usize,
    ) -> (Option<Duration>, Option<DynamicLimitReason>) {
        match self.fallback_bucket.calculate_wait_time(weight) {
            None => (None, None),
            Some(wait_time) => (Some(wait_time), Some(DynamicLimitReason::FixedWindowRate)),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FixedWindowRateLimiterConfig {
    pub limit: usize,
    pub refill_rate: Duration,
    pub limiter_buffer_pct: f32,
    pub exit_status: reqwest::StatusCode,
}

impl FixedWindowRateLimiterConfig {
    pub fn new(
        limit: usize,
        refill_rate: Duration,
        limiter_buffer_pct: f32,
        exit_status: reqwest::StatusCode,
    ) -> Self {
        Self {
            limit,
            refill_rate,
            limiter_buffer_pct,
            exit_status,
        }
    }
}

pub struct FixedWindowRateLimiter {
    bucket: FixedWindowBucket,
    exit_status: reqwest::StatusCode,
}

impl FixedWindowRateLimiter {
    pub fn new(config: FixedWindowRateLimiterConfig) -> Self {
        let keep_ratio = (1.0 - config.limiter_buffer_pct).clamp(0.0, 1.0);
        let effective_limit = (config.limit as f32 * keep_ratio) as usize;

        Self {
            bucket: FixedWindowBucket::new(effective_limit, config.refill_rate),
            exit_status: config.exit_status,
        }
    }
}

impl RateLimiter for FixedWindowRateLimiter {
    fn prepare_request(&mut self, weight: usize) -> Option<Duration> {
        self.bucket.calculate_wait_time(weight)
    }

    fn update_from_response(&mut self, _response: &reqwest::Response, weight: usize) {
        self.bucket.consume_tokens(weight);
    }

    fn should_exit_on_response(&self, response: &reqwest::Response) -> bool {
        response.status() == self.exit_status
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DynamicRateLimiterConfig {
    pub max_weight: usize,
    pub refill_rate: Duration,
    pub limiter_buffer_pct: f32,
    pub used_weight_header: &'static str,
    pub exit_status: reqwest::StatusCode,
    pub extra_exit_status: Option<reqwest::StatusCode>,
}

impl DynamicRateLimiterConfig {
    pub fn new(
        max_weight: usize,
        refill_rate: Duration,
        limiter_buffer_pct: f32,
        used_weight_header: &'static str,
        exit_status: reqwest::StatusCode,
        extra_exit_status: Option<reqwest::StatusCode>,
    ) -> Self {
        Self {
            max_weight,
            refill_rate,
            limiter_buffer_pct,
            used_weight_header,
            exit_status,
            extra_exit_status,
        }
    }
}

pub struct HeaderDynamicRateLimiter {
    bucket: DynamicBucket,
    used_weight_header: &'static str,
    exit_status: reqwest::StatusCode,
    extra_exit_status: Option<reqwest::StatusCode>,
}

impl HeaderDynamicRateLimiter {
    pub fn new(config: DynamicRateLimiterConfig) -> Self {
        let keep_ratio = (1.0 - config.limiter_buffer_pct).clamp(0.0, 1.0);
        let effective_limit = (config.max_weight as f32 * keep_ratio) as usize;

        Self {
            bucket: DynamicBucket::new(effective_limit, config.refill_rate),
            used_weight_header: config.used_weight_header,
            exit_status: config.exit_status,
            extra_exit_status: config.extra_exit_status,
        }
    }
}

impl RateLimiter for HeaderDynamicRateLimiter {
    fn prepare_request(&mut self, weight: usize) -> Option<Duration> {
        let (wait_time, _reason) = self.bucket.prepare_request(weight);
        wait_time
    }

    fn update_from_response(&mut self, response: &reqwest::Response, _weight: usize) {
        if let Some(header_value) = response
            .headers()
            .get(self.used_weight_header)
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.parse::<usize>().ok())
        {
            self.bucket.update_weight(header_value);
        }
    }

    fn should_exit_on_response(&self, response: &reqwest::Response) -> bool {
        let status = response.status();
        status == self.exit_status || Some(status) == self.extra_exit_status
    }

    fn background_wait(&self, share: f32) -> Option<Duration> {
        (self.bucket.used_share() >= share).then(|| self.bucket.until_window_reset())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exchange_weight_expires_at_the_next_wall_clock_window() {
        let mut bucket = DynamicBucket::new(2_400, Duration::from_secs(60));
        bucket.header_usage = Some((bucket.window_at(119), 2_399));

        let used = bucket.header_weight_at(119).unwrap();
        assert_eq!(
            bucket.prepare_with_header_data(5, used, 119),
            (
                Some(Duration::from_millis(1_500)),
                Some(DynamicLimitReason::HeaderRate)
            ),
        );
        assert_eq!(bucket.header_weight_at(120), None);
        assert_eq!(bucket.header_weight_at(121), None);
    }
}
