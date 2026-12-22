//! Randomness straight from the operating system, for one-shot tokens and retry
//! jitter.
//!
//! The app draws a few dozen random bytes per sign-in or confirmation and one
//! number per retry, so a user-space generator buys nothing here. `getrandom` is
//! compiled for other dependencies regardless, which makes this the whole dependency.

/// Fills `buf` from the OS CSPRNG.
///
/// Panics when the OS has no random source to give. Nothing can stand in for it:
/// a PKCE verifier or confirmation token built from anything weaker is worse
/// than a flow that never starts.
pub(crate) fn fill(buf: &mut [u8]) {
    getrandom::fill(buf).expect("the operating system's random source is unavailable");
}

fn next_u64() -> u64 {
    let mut bytes = [0u8; 8];
    fill(&mut bytes);
    u64::from_le_bytes(bytes)
}

/// A number in `0..=max`, for jitter only: the modulo leaves a bias far too
/// small to matter when spreading retries, and too large for a secret.
pub(crate) fn below_or_equal(max: u64) -> u64 {
    match max.checked_add(1) {
        Some(span) => next_u64() % span,
        None => next_u64(),
    }
}

/// A number in `[0, 1)`, built from the 53 bits an `f64` holds exactly.
pub(crate) fn fraction() -> f64 {
    (next_u64() >> 11) as f64 / (1u64 << 53) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_overwrites_the_buffer() {
        let mut a = [0u8; 32];
        let mut b = [0u8; 32];
        fill(&mut a);
        fill(&mut b);
        assert_ne!(a, [0u8; 32]);
        assert_ne!(a, b, "two draws of 256 bits must differ");
    }

    #[test]
    fn below_or_equal_stays_in_range_and_reaches_both_ends() {
        assert_eq!(below_or_equal(0), 0);
        let draws: Vec<u64> = (0..2000).map(|_| below_or_equal(3)).collect();
        assert!(draws.iter().all(|n| *n <= 3));
        for wanted in 0..=3 {
            assert!(draws.contains(&wanted), "{wanted} never drawn in 2000");
        }
        // The full range has no `max + 1` to take a remainder by.
        let _ = below_or_equal(u64::MAX);
    }

    #[test]
    fn fraction_stays_in_the_half_open_unit_interval() {
        let draws: Vec<f64> = (0..2000).map(|_| fraction()).collect();
        assert!(draws.iter().all(|f| (0.0..1.0).contains(f)));
        assert!(draws.iter().any(|f| *f != draws[0]));
    }
}
