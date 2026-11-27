//! Exchange time. Candle buckets, history ranges and bar countdowns must follow the exchange's
//! clock, not the PC's: a PC clock a minute off puts the chart one candle behind (a missing bar
//! between history and the live stream, a countdown that is wrong). The app measures the offset
//! against the exchange server time and every "now" in the data path goes through here.

use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Exchange time minus PC time, in milliseconds.
static OFFSET_MS: AtomicI64 = AtomicI64::new(0);

/// PC clock in Unix ms, uncorrected.
pub fn system_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Current exchange time in Unix ms.
pub fn now_ms() -> u64 {
    system_ms().saturating_add_signed(OFFSET_MS.load(Ordering::Relaxed))
}

pub fn offset_ms() -> i64 {
    OFFSET_MS.load(Ordering::Relaxed)
}

pub fn set_offset_ms(offset: i64) {
    OFFSET_MS.store(offset, Ordering::Relaxed);
}

/// Offset from one server-time sample taken between `sent_ms` and `received_ms` (PC clock):
/// the server stamped it about half way through the round trip.
pub fn offset_from_sample(sent_ms: u64, received_ms: u64, server_ms: u64) -> i64 {
    let midpoint = sent_ms + received_ms.saturating_sub(sent_ms) / 2;
    server_ms as i64 - midpoint as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_offset_uses_round_trip_midpoint() {
        // PC sent at 1000, got the answer at 1200, server said 84_100: PC is 83 s behind
        assert_eq!(offset_from_sample(1_000, 1_200, 84_100), 83_000);
        assert_eq!(offset_from_sample(5_000, 5_000, 4_000), -1_000);
    }
}
