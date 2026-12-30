//! The values of the caller's environment that a program in the secure mode
//! refuses. `secure` is asked for a value of the refused form alone.
//!
//! Host tests: `rustc --test --edition 2024 src/header/stdlib/caller.rs`.

/// Whether the `TZ` value `tz` is refused: an absolute path, with or without
/// the leading colon. A zone name and a POSIX rule pass.
pub(crate) fn zone_refused(tz: &str, secure: impl FnOnce() -> bool) -> bool {
    tz.strip_prefix(':').unwrap_or(tz).starts_with('/') && secure()
}

/// Whether the value of a locale variable, which becomes a part of a file
/// name, is refused: a value with a slash.
pub(crate) fn locale_refused(value: &[u8], secure: impl FnOnce() -> bool) -> bool {
    value.contains(&b'/') && secure()
}

#[cfg(test)]
mod tests {
    use super::{locale_refused, zone_refused};

    #[test]
    fn an_absolute_zone_is_refused_in_the_secure_mode_alone() {
        for tz in ["/etc/shadow", ":/etc/shadow", "/usr/share/zoneinfo/UTC"] {
            assert!(zone_refused(tz, || true), "{tz}");
            assert!(!zone_refused(tz, || false), "{tz}");
        }
    }

    #[test]
    fn zone_names_and_rules_pass_without_asking() {
        for tz in [
            "",
            ":",
            "UTC",
            "Europe/Berlin",
            ":America/New_York",
            "EST5EDT,M3.2.0/2,M11.1.0/2",
            "<+03>-3",
        ] {
            assert!(!zone_refused(tz, || panic!("asked for {tz}")), "{tz}");
        }
    }

    #[test]
    fn a_locale_value_with_a_slash_is_refused_in_the_secure_mode_alone() {
        for value in [b"../../../tmp/x".as_slice(), b"/tmp/x", b"de_DE/x"] {
            assert!(locale_refused(value, || true));
            assert!(!locale_refused(value, || false));
        }
        for value in [b"C".as_slice(), b"de_DE.UTF-8", b"..", b""] {
            assert!(!locale_refused(value, || panic!("asked")));
        }
    }
}
