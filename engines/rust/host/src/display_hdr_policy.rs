use super::display_preparation::Preparation;

#[derive(Clone, Copy, Default)]
pub(crate) struct DisplayHdrPolicy {
    automatic: bool,
}

impl DisplayHdrPolicy {
    pub(crate) fn read(preparation: Option<&str>, hdr: Option<&str>) -> Self {
        Self {
            automatic: Preparation::read(preparation).is_some()
                && matches!(hdr, None | Some("auto")),
        }
    }

    pub(crate) fn requested(self, hdr_mode: Option<&str>, prepared_display: bool) -> Option<bool> {
        if !self.automatic || prepared_display {
            return None;
        }
        let Some(value) = hdr_mode.filter(|value| !value.is_empty()) else {
            return Some(false);
        };
        let digits = value.strip_prefix('-').unwrap_or(value);
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        value.parse::<i64>().ok().map(|value| value != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::DisplayHdrPolicy;

    #[test]
    fn follows_hdr_mode_only_with_display_preparation_and_auto() {
        for preparation in [
            None,
            Some("disabled"),
            Some("unknown"),
            Some("EnsureActive"),
        ] {
            assert_eq!(
                DisplayHdrPolicy::read(preparation, Some("auto")).requested(Some("1"), false),
                None
            );
        }
        for preparation in [
            "verify_only",
            "ensure_active",
            "ensure_primary",
            "ensure_only_display",
        ] {
            for hdr in [None, Some("auto")] {
                let policy = DisplayHdrPolicy::read(Some(preparation), hdr);
                assert_eq!(policy.requested(Some("1"), false), Some(true));
                assert_eq!(policy.requested(Some("0"), false), Some(false));
                assert_eq!(policy.requested(Some("1"), true), None);
            }
            for hdr in ["disabled", "Auto", "unknown"] {
                assert_eq!(
                    DisplayHdrPolicy::read(Some(preparation), Some(hdr))
                        .requested(Some("1"), false),
                    None
                );
            }
        }
    }

    #[test]
    fn absent_and_numeric_requests_preserve_the_hdr_protocol_default() {
        let auto = DisplayHdrPolicy::read(Some("verify_only"), None);
        for value in [None, Some(""), Some("0"), Some("000"), Some("-0")] {
            assert_eq!(auto.requested(value, false), Some(false), "{value:?}");
        }
        for value in [
            "1",
            "002",
            "-1",
            "9223372036854775807",
            "-9223372036854775808",
        ] {
            assert_eq!(auto.requested(Some(value), false), Some(true), "{value}");
        }
        for value in ["true", "1x", "+1", " 1", "-", "9223372036854775808"] {
            assert_eq!(auto.requested(Some(value), false), None, "{value}");
        }
    }
}
