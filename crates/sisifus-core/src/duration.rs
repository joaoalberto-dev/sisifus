use std::time::Duration;

/// Describes a duration with its two largest units, such as `7 h 12 min`.
///
/// Rounds up, because someone who comes back too early is refused again.
pub(crate) fn describe(duration: Duration) -> String {
    let seconds = duration
        .as_secs()
        .saturating_add(u64::from(duration.subsec_nanos() > 0));
    let minutes = seconds.div_ceil(60);
    let hours = seconds.div_ceil(60 * 60);

    let (large, large_unit, small, small_unit) = if seconds < 60 {
        return format!("{seconds} s");
    } else if seconds < 60 * 60 {
        (seconds / 60, "min", seconds % 60, "s")
    } else if minutes < 24 * 60 {
        (minutes / 60, "h", minutes % 60, "min")
    } else {
        (hours / 24, "d", hours % 24, "h")
    };
    if small == 0 {
        format!("{large} {large_unit}")
    } else {
        format!("{large} {large_unit} {small} {small_unit}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_show_two_units_and_round_up() {
        const MINUTE: u64 = 60;
        const HOUR: u64 = 60 * MINUTE;
        const DAY: u64 = 24 * HOUR;
        let cases = [
            (0, "0 s"),
            (45, "45 s"),
            (MINUTE, "1 min"),
            (12 * MINUTE + 5, "12 min 5 s"),
            (HOUR, "1 h"),
            (7 * HOUR + 12 * MINUTE, "7 h 12 min"),
            (7 * HOUR + 12 * MINUTE + 1, "7 h 13 min"),
            (DAY - 1, "1 d"),
            (DAY + 3 * HOUR, "1 d 3 h"),
            (DAY + 3 * HOUR + 1, "1 d 4 h"),
        ];
        for (seconds, text) in cases {
            assert_eq!(describe(Duration::from_secs(seconds)), text);
        }

        assert_eq!(describe(Duration::from_millis(1)), "1 s");
        assert_eq!(describe(Duration::from_millis(59_001)), "1 min");
        // A server can send any number. It must not make the program panic.
        assert!(describe(Duration::MAX).contains(" d"));
    }
}
