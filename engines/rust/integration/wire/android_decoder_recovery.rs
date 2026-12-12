//! Android MediaCodec exception escalation policy. Platform exception inspection, atomic state
//! publication, diagnostics, and MediaCodec operations remain in Java.

/// Merge an exception's requested recovery with the currently scheduled recovery.
/// `exception_kind`: 0 = legacy IllegalStateException, 1 = recoverable CodecException,
/// 2 = non-recoverable CodecException. Returns -1 for an invalid recovery state/kind.
fn merge(current: i32, exception_kind: i32) -> i32 {
    if !(0..=3).contains(&current) || !(0..=2).contains(&exception_kind) {
        return -1;
    }

    let requested = if exception_kind == 1 { 2 } else { 3 };
    match (current, requested) {
        (0, _) => requested,
        (1, _) => requested,
        (2, 3) => 3,
        (2, 2) | (3, _) => current,
        _ => -1,
    }
}

#[no_mangle]
pub extern "C" fn pl_android_decoder_recovery_merge(current: i32, exception_kind: i32) -> i32 {
    merge(current, exception_kind)
}

#[cfg(test)]
mod tests {
    use super::merge;

    #[test]
    fn maps_exception_kind_to_restart_or_reset() {
        assert_eq!(merge(0, 1), 2);
        assert_eq!(merge(0, 2), 3);
        assert_eq!(merge(0, 0), 3);
    }

    #[test]
    fn promotes_flush_and_restart_without_downgrading_stronger_recovery() {
        for kind in 0..=2 {
            assert_eq!(merge(1, kind), if kind == 1 { 2 } else { 3 });
        }
        assert_eq!(merge(2, 1), 2);
        assert_eq!(merge(2, 0), 3);
        assert_eq!(merge(2, 2), 3);
        assert_eq!(merge(3, 0), 3);
        assert_eq!(merge(3, 1), 3);
        assert_eq!(merge(3, 2), 3);
    }

    #[test]
    fn rejects_unknown_state_and_exception_kind() {
        assert_eq!(merge(-1, 0), -1);
        assert_eq!(merge(4, 0), -1);
        assert_eq!(merge(0, -1), -1);
        assert_eq!(merge(0, 3), -1);
    }

    #[test]
    fn matches_pinned_java_cas_escalation_for_the_full_state_matrix() {
        // This is the original handleDecoderException CAS policy: recoverable CodecException
        // promotes NONE/FLUSH to RESTART; all other accepted exceptions promote NONE/FLUSH/
        // RESTART to RESET; already-stronger states stay unchanged; other states throw.
        fn pinned_java(current: i32, exception_kind: i32) -> i32 {
            let requested = if exception_kind == 1 { 2 } else { 3 };
            match (current, requested) {
                (0, _) => requested,
                (1, _) => requested,
                (2, 2) | (3, 2) | (3, 3) => current,
                (2, 3) => 3,
                _ => -1,
            }
        }

        for current in -1..=4 {
            for kind in 0..=2 {
                assert_eq!(merge(current, kind), pinned_java(current, kind),
                    "state={current}, exception_kind={kind}");
            }
        }
    }
}
