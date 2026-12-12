use std::ffi::c_void;

pub const INIT: i32 = 0;
pub const START_CALLBACK: i32 = 1;
pub const START_RECEIVE: i32 = 2;
pub const START_DECODER: i32 = 3;
pub const IS_DIRECT_SUBMIT: i32 = 4;
pub const STOP_CALLBACK: i32 = 5;
pub const INTERRUPT_RECEIVE: i32 = 6;
pub const SIGNAL_QUEUE_SHUTDOWN: i32 = 7;
pub const INTERRUPT_DECODER: i32 = 8;
pub const JOIN_RECEIVE: i32 = 9;
pub const JOIN_DECODER: i32 = 10;
pub const CLEANUP: i32 = 11;

type Step = unsafe extern "C" fn(*mut c_void, i32) -> i32;

/// Orchestrate callback, receive, and decoder startup while leaving platform
/// thread and callback operations in the Android C adapter.
#[no_mangle]
pub unsafe extern "C" fn pl_audio_stream_start(ctx: *mut c_void, step: Step) -> i32 {
    let err = step(ctx, INIT);
    if err != 0 {
        return err;
    }
    step(ctx, START_CALLBACK);

    let err = step(ctx, START_RECEIVE);
    if err != 0 {
        step(ctx, STOP_CALLBACK);
        step(ctx, CLEANUP);
        return err;
    }
    let direct_submit = step(ctx, IS_DIRECT_SUBMIT) != 0;

    if !direct_submit {
        let err = step(ctx, START_DECODER);
        if err != 0 {
            step(ctx, STOP_CALLBACK);
            step(ctx, INTERRUPT_RECEIVE);
            step(ctx, JOIN_RECEIVE);
            step(ctx, CLEANUP);
            return err;
        }
    }
    0
}

/// Stop ordering is significant: stop callbacks before interrupting receive;
/// wake and join the decoder only for queued-submit renderers.
#[no_mangle]
pub unsafe extern "C" fn pl_audio_stream_stop(ctx: *mut c_void, step: Step) {
    step(ctx, STOP_CALLBACK);
    step(ctx, INTERRUPT_RECEIVE);
    let direct_submit = step(ctx, IS_DIRECT_SUBMIT) != 0;
    if !direct_submit {
        step(ctx, SIGNAL_QUEUE_SHUTDOWN);
        step(ctx, INTERRUPT_DECODER);
    }
    step(ctx, JOIN_RECEIVE);
    if step(ctx, IS_DIRECT_SUBMIT) == 0 {
        step(ctx, JOIN_DECODER);
    }
    step(ctx, CLEANUP);
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" fn record(ctx: *mut c_void, stage: i32) -> i32 {
        let state = &mut *ctx.cast::<State>();
        state.steps.push(stage);
        match stage {
            INIT => state.init_error,
            IS_DIRECT_SUBMIT => i32::from(state.direct_submit),
            START_RECEIVE => state.receive_error,
            START_DECODER => state.decoder_error,
            _ => 0,
        }
    }

    #[derive(Default)]
    struct State {
        steps: Vec<i32>,
        init_error: i32,
        receive_error: i32,
        decoder_error: i32,
        direct_submit: bool,
    }

    fn run_start(state: &mut State) -> i32 {
        unsafe { pl_audio_stream_start((state as *mut State).cast(), record) }
    }

    fn run_stop(state: &mut State) {
        unsafe { pl_audio_stream_stop((state as *mut State).cast(), record) }
    }

    #[test]
    fn queued_decoder_start_failure_unwinds_only_started_resources() {
        let mut state = State {
            decoder_error: 17,
            ..State::default()
        };
        assert_eq!(run_start(&mut state), 17);
        assert_eq!(
            state.steps,
            [
                INIT,
                START_CALLBACK,
                START_RECEIVE,
                IS_DIRECT_SUBMIT,
                START_DECODER,
                STOP_CALLBACK,
                INTERRUPT_RECEIVE,
                JOIN_RECEIVE,
                CLEANUP
            ]
        );
    }

    #[test]
    fn receive_start_failure_does_not_interrupt_unstarted_threads() {
        let mut state = State {
            receive_error: 9,
            ..State::default()
        };
        assert_eq!(run_start(&mut state), 9);
        assert_eq!(
            state.steps,
            [INIT, START_CALLBACK, START_RECEIVE, STOP_CALLBACK, CLEANUP]
        );
    }

    #[test]
    fn init_failure_has_no_callback_or_thread_rollback() {
        let mut state = State {
            init_error: -4,
            ..State::default()
        };
        assert_eq!(run_start(&mut state), -4);
        assert_eq!(state.steps, [INIT]);
    }

    #[test]
    fn direct_submit_skips_decoder_thread_and_stop_queue_wakeup() {
        let mut state = State {
            direct_submit: true,
            ..State::default()
        };
        assert_eq!(run_start(&mut state), 0);
        assert_eq!(
            state.steps,
            [INIT, START_CALLBACK, START_RECEIVE, IS_DIRECT_SUBMIT]
        );
        state.steps.clear();
        run_stop(&mut state);
        assert_eq!(
            state.steps,
            [
                STOP_CALLBACK,
                INTERRUPT_RECEIVE,
                IS_DIRECT_SUBMIT,
                JOIN_RECEIVE,
                IS_DIRECT_SUBMIT,
                CLEANUP
            ]
        );
    }

    #[test]
    fn queued_submit_stop_wakes_and_joins_both_threads_in_order() {
        let mut state = State::default();
        run_stop(&mut state);
        assert_eq!(
            state.steps,
            [
                STOP_CALLBACK,
                INTERRUPT_RECEIVE,
                IS_DIRECT_SUBMIT,
                SIGNAL_QUEUE_SHUTDOWN,
                INTERRUPT_DECODER,
                JOIN_RECEIVE,
                IS_DIRECT_SUBMIT,
                JOIN_DECODER,
                CLEANUP
            ]
        );
    }
}
