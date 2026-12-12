pub const WAIT_FOR_READABLE: i32 = 0;
pub const DRAIN_PENDING_RECEIVES: i32 = 1;
pub const WAIT_FOR_DISCONNECT: i32 = 2;

pub const PROCESS_SERVICE_RESULT: i32 = 0;
pub const REMOVE_DISCONNECT_INTERCEPT: i32 = 1;
pub const TERMINATE_ON_TIMEOUT: i32 = 2;

/// Choose the ENet wait action after the nonblocking service poll returned empty.
/// Socket access and ENet calls stay with the Android C platform adapter.
#[no_mangle]
pub extern "C" fn pl_control_poll_plan(disconnect_pending: bool, has_intercept: bool) -> i32 {
    if !disconnect_pending {
        WAIT_FOR_READABLE
    } else if has_intercept {
        DRAIN_PENDING_RECEIVES
    } else {
        WAIT_FOR_DISCONNECT
    }
}

#[no_mangle]
pub extern "C" fn pl_control_poll_timeout(plan: i32) -> u32 {
    match plan {
        DRAIN_PENDING_RECEIVES => 100,
        WAIT_FOR_DISCONNECT => 1000,
        _ => 0,
    }
}

/// Decide what an empty bounded service call means for disconnect recovery.
#[no_mangle]
pub extern "C" fn pl_control_timeout_result(plan: i32, result: i32) -> i32 {
    if result != 0 {
        return PROCESS_SERVICE_RESULT;
    }
    match plan {
        DRAIN_PENDING_RECEIVES => REMOVE_DISCONNECT_INTERCEPT,
        WAIT_FOR_DISCONNECT => TERMINATE_ON_TIMEOUT,
        _ => PROCESS_SERVICE_RESULT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_poll_waits_for_readability_and_enet_timer() {
        let plan = pl_control_poll_plan(false, true);
        assert_eq!(plan, WAIT_FOR_READABLE);
        assert_eq!(pl_control_poll_timeout(plan), 0);
        assert_eq!(pl_control_timeout_result(plan, 0), PROCESS_SERVICE_RESULT);
    }

    #[test]
    fn disconnect_drain_removes_intercept_only_after_quiet_window() {
        let plan = pl_control_poll_plan(true, true);
        assert_eq!(plan, DRAIN_PENDING_RECEIVES);
        assert_eq!(pl_control_poll_timeout(plan), 100);
        assert_eq!(
            pl_control_timeout_result(plan, 0),
            REMOVE_DISCONNECT_INTERCEPT
        );
        assert_eq!(pl_control_timeout_result(plan, 1), PROCESS_SERVICE_RESULT);
    }

    #[test]
    fn disconnect_without_intercept_is_bounded_before_termination() {
        let plan = pl_control_poll_plan(true, false);
        assert_eq!(plan, WAIT_FOR_DISCONNECT);
        assert_eq!(pl_control_poll_timeout(plan), 1000);
        assert_eq!(pl_control_timeout_result(plan, 0), TERMINATE_ON_TIMEOUT);
        assert_eq!(pl_control_timeout_result(plan, -1), PROCESS_SERVICE_RESULT);
    }
}
