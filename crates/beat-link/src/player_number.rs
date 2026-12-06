//! Rules for the device number the virtual CDJ picks for itself.
//!
//! Only players 1–4 can send status, become tempo master and take part in sync.
//! Players 5 and 6 belong to CDJ-3000s on six-channel mixers, so we never take
//! them, and fall back to 7 and above when 1–4 are all in use. Real players
//! always come first. A self-assigned player number is given up to any device
//! that claims it, and is avoided for a while afterwards so the player has
//! time to announce itself. We move back into 1–4 only after a number there
//! has been free for a while, which leaves time for a rebooting player to come
//! back to its own number.

use std::collections::HashSet;
use std::ops::RangeInclusive;
use std::time::{Duration, Instant};

/// The player numbers that can send status packets and become tempo master.
pub const STANDARD_PLAYER_NUMBERS: RangeInclusive<u8> = 1..=4;

/// The numbers used when no standard player number is free. 5 and 6 are left for
/// CDJ-3000s on six-channel mixers, and 16 and above belong to mixers and rekordbox.
pub const FALLBACK_NUMBERS: RangeInclusive<u8> = 7..=15;

/// How long a number we gave up to another device stays off-limits.
pub const YIELDED_NUMBER_HOLD: Duration = Duration::from_secs(20);

/// Whether `number` is one of the standard player numbers (1–4).
pub fn is_standard_player_number(number: u8) -> bool {
    STANDARD_PLAYER_NUMBERS.contains(&number)
}

/// The order in which to try device numbers when choosing our own. When we want to
/// act as a player, that is 4 down to 1, then 7 to 15; otherwise just 7 to 15.
/// Starting from 4 leaves the low numbers for players that join later and pick the
/// lowest free number themselves, so their numbers don't shift.
pub fn self_assignment_order(want_player_number: bool) -> impl Iterator<Item = u8> {
    STANDARD_PLAYER_NUMBERS
        .rev()
        .filter(move |_| want_player_number)
        .chain(FALLBACK_NUMBERS)
}

/// Pick the first number in [`self_assignment_order`] that is not unavailable.
pub fn choose_device_number(want_player_number: bool, unavailable: &HashSet<u8>) -> Option<u8> {
    self_assignment_order(want_player_number).find(|n| !unavailable.contains(n))
}

/// Numbers given up to other devices, each held back for [`YIELDED_NUMBER_HOLD`].
#[derive(Debug, Default)]
pub struct YieldedNumbers {
    yielded: Vec<(u8, Instant)>,
}

impl YieldedNumbers {
    /// Record that we gave `number` up at `now`.
    pub fn record(&mut self, number: u8, now: Instant) {
        self.yielded.retain(|(n, _)| *n != number);
        self.yielded.push((number, now));
    }

    /// The numbers still being held back at `now`.
    pub fn held(&mut self, now: Instant) -> HashSet<u8> {
        self.yielded
            .retain(|(_, at)| now.saturating_duration_since(*at) < YIELDED_NUMBER_HOLD);
        self.yielded.iter().map(|(n, _)| *n).collect()
    }
}

/// Watches the standard player numbers while we are using a higher one, to tell
/// when one has been free long enough for us to move into it.
#[derive(Debug, Default)]
pub struct FreeNumberWatch {
    free_since: [Option<Instant>; 4],
}

impl FreeNumberWatch {
    /// Forget what has been seen (for example after changing number).
    pub fn reset(&mut self) {
        self.free_since = [None; 4];
    }

    /// Note which standard numbers are unavailable at `now`. Returns the highest
    /// standard number that has been free for at least `wait`, if any.
    pub fn observe(
        &mut self,
        now: Instant,
        unavailable: &HashSet<u8>,
        wait: Duration,
    ) -> Option<u8> {
        for (slot, number) in self.free_since.iter_mut().zip(STANDARD_PLAYER_NUMBERS) {
            if unavailable.contains(&number) {
                *slot = None;
            } else if slot.is_none() {
                *slot = Some(now);
            }
        }
        STANDARD_PLAYER_NUMBERS.rev().find(|n| {
            self.free_since[usize::from(n - 1)]
                .is_some_and(|since| now.saturating_duration_since(since) >= wait)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(numbers: &[u8]) -> HashSet<u8> {
        numbers.iter().copied().collect()
    }

    #[test]
    fn prefers_the_highest_free_player_number() {
        assert_eq!(choose_device_number(true, &set(&[])), Some(4));
        assert_eq!(choose_device_number(true, &set(&[1, 2])), Some(4));
        assert_eq!(choose_device_number(true, &set(&[4])), Some(3));
        assert_eq!(choose_device_number(true, &set(&[2, 3, 4])), Some(1));
    }

    #[test]
    fn skips_five_and_six_when_every_player_number_is_taken() {
        assert_eq!(choose_device_number(true, &set(&[1, 2, 3, 4])), Some(7));
        assert_eq!(choose_device_number(true, &set(&[1, 2, 3, 4, 7])), Some(8));
        assert!(self_assignment_order(true).all(|n| n != 5 && n != 6 && n != 0 && n < 16));
    }

    #[test]
    fn without_a_player_number_starts_at_seven() {
        assert_eq!(choose_device_number(false, &set(&[])), Some(7));
        assert_eq!(self_assignment_order(false).next(), Some(7));
    }

    #[test]
    fn gives_up_when_nothing_is_free() {
        let all: HashSet<u8> = (1..=15).collect();
        assert_eq!(choose_device_number(true, &all), None);
    }

    #[test]
    fn yielded_numbers_are_held_back_for_a_while() {
        let start = Instant::now();
        let mut yielded = YieldedNumbers::default();
        yielded.record(4, start);
        assert_eq!(yielded.held(start + Duration::from_secs(1)), set(&[4]));
        assert_eq!(choose_device_number(true, &yielded.held(start)), Some(3));
        assert!(yielded.held(start + YIELDED_NUMBER_HOLD).is_empty());
    }

    #[test]
    fn free_number_watch_waits_before_reporting() {
        let wait = Duration::from_secs(60);
        let start = Instant::now();
        let mut watch = FreeNumberWatch::default();
        assert_eq!(watch.observe(start, &set(&[1, 2, 3, 4]), wait), None);
        // Player 2 leaves.
        assert_eq!(
            watch.observe(start + Duration::from_secs(1), &set(&[1, 3, 4]), wait),
            None
        );
        assert_eq!(
            watch.observe(start + Duration::from_secs(60), &set(&[1, 3, 4]), wait),
            None
        );
        assert_eq!(
            watch.observe(start + Duration::from_secs(61), &set(&[1, 3, 4]), wait),
            Some(2)
        );
    }

    #[test]
    fn free_number_watch_restarts_when_a_player_returns() {
        let wait = Duration::from_secs(60);
        let start = Instant::now();
        let mut watch = FreeNumberWatch::default();
        watch.observe(start, &set(&[1, 3, 4]), wait);
        // Player 2 comes back after a reboot, then leaves again.
        watch.observe(start + Duration::from_secs(40), &set(&[1, 2, 3, 4]), wait);
        watch.observe(start + Duration::from_secs(50), &set(&[1, 3, 4]), wait);
        assert_eq!(
            watch.observe(start + Duration::from_secs(70), &set(&[1, 3, 4]), wait),
            None
        );
        assert_eq!(
            watch.observe(start + Duration::from_secs(110), &set(&[1, 3, 4]), wait),
            Some(2)
        );
    }

    #[test]
    fn free_number_watch_prefers_the_highest_number() {
        let wait = Duration::from_secs(1);
        let start = Instant::now();
        let mut watch = FreeNumberWatch::default();
        watch.observe(start, &set(&[2, 4]), wait);
        assert_eq!(watch.observe(start + wait, &set(&[2, 4]), wait), Some(3));
        watch.reset();
        assert_eq!(watch.observe(start + wait, &set(&[2, 4]), wait), None);
    }
}
