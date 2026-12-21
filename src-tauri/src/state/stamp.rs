//! [`Stamp`]: when something was stored, on the two clocks an age is judged by.

use std::time::{Duration, Instant};

use jiff::Timestamp;

/// One moment, read off the monotonic clock and the wall clock together.
///
/// Neither clock is enough alone. A wall clock can be set back, which would keep an
/// old entry fresh for as long as the step. An `Instant` cannot, but it stops while
/// a Mac or Linux machine sleeps: a five-minute approval given before the lid closed
/// was still good the next morning, and last night's online/offline inventory was
/// served as current.
#[derive(Clone, Copy, Debug)]
pub struct Stamp {
    pub(super) at: Instant,
    pub(super) wall: Timestamp,
}

impl Stamp {
    pub(super) fn now() -> Self {
        Self {
            at: Instant::now(),
            wall: Timestamp::now(),
        }
    }

    /// How old this stamp is at `now`: the longer of the two ages, so a limit has to
    /// hold on both clocks. A wall clock that moved backwards gives a negative age,
    /// which says nothing, and leaves the monotonic one to decide.
    pub(super) fn age(&self, now: Self) -> Duration {
        let monotonic = now.at.saturating_duration_since(self.at);
        let wall = Duration::try_from(now.wall.duration_since(self.wall)).unwrap_or_default();
        monotonic.max(wall)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::SignedDuration;

    /// `(seconds on the monotonic clock, seconds on the wall clock)` between the
    /// stamp and the reading, and the age they make.
    #[test]
    fn an_age_is_the_longer_of_the_two_clocks_and_never_a_negative_one() {
        let stamp = Stamp::now();
        for (at, wall, expected, why) in [
            (60, 60, 60, "both clocks ran"),
            (60, 8 * 3600, 8 * 3600, "the computer slept"),
            (60, -3600, 60, "the wall clock was set back an hour"),
            (60, 59, 60, "the wall clock was slewed"),
        ] {
            let now = Stamp {
                at: stamp.at + Duration::from_secs(at),
                wall: stamp.wall + SignedDuration::from_secs(wall),
            };
            assert_eq!(stamp.age(now), Duration::from_secs(expected), "{why}");
        }
    }
}
