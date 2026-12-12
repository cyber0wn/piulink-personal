use std::ffi::c_void;

pub const RESET_FIRST_FRAME: i32 = 0;
pub const SETUP_RENDERER: i32 = 1;
pub const BIND_RTP: i32 = 2;
pub const START_CALLBACK: i32 = 3;
pub const START_RECEIVE: i32 = 4;
pub const NEEDS_DECODER: i32 = 5;
pub const START_DECODER: i32 = 6;
pub const IS_GEN3: i32 = 7;
pub const CONNECT_FIRST_FRAME: i32 = 8;
pub const START_PING: i32 = 9;
pub const STOP_CALLBACK: i32 = 10;
pub const STOP_DEPACKETIZER: i32 = 11;
pub const INTERRUPT_PING: i32 = 12;
pub const INTERRUPT_RECEIVE: i32 = 13;
pub const INTERRUPT_DECODER: i32 = 14;
pub const SHUTDOWN_FIRST_FRAME: i32 = 15;
pub const JOIN_PING: i32 = 16;
pub const JOIN_RECEIVE: i32 = 17;
pub const JOIN_DECODER: i32 = 18;
pub const CLOSE_FIRST_FRAME: i32 = 19;
pub const CLOSE_RTP: i32 = 20;
pub const CLEANUP_RENDERER: i32 = 21;
pub const GET_SOCKET_ERROR: i32 = 22;

type Step = unsafe extern "C" fn(*mut c_void, i32) -> i32;

unsafe fn needs_decoder(ctx: *mut c_void, step: Step) -> bool {
    step(ctx, NEEDS_DECODER) != 0
}

/// Start the renderer, receive/decode workers, legacy first-frame connection,
/// and ping worker. C performs each platform operation through the step callback.
#[no_mangle]
pub unsafe extern "C" fn pl_video_stream_start(ctx: *mut c_void, step: Step) -> i32 {
    step(ctx, RESET_FIRST_FRAME);
    let err = step(ctx, SETUP_RENDERER);
    if err != 0 {
        return err;
    }
    let err = step(ctx, BIND_RTP);
    if err != 0 {
        step(ctx, CLEANUP_RENDERER);
        return step(ctx, GET_SOCKET_ERROR);
    }

    step(ctx, START_CALLBACK);
    let err = step(ctx, START_RECEIVE);
    if err != 0 {
        step(ctx, STOP_CALLBACK);
        step(ctx, CLOSE_RTP);
        step(ctx, CLEANUP_RENDERER);
        return err;
    }

    if needs_decoder(ctx, step) {
        let err = step(ctx, START_DECODER);
        if err != 0 {
            step(ctx, STOP_CALLBACK);
            step(ctx, INTERRUPT_RECEIVE);
            step(ctx, JOIN_RECEIVE);
            step(ctx, CLOSE_RTP);
            step(ctx, CLEANUP_RENDERER);
            return err;
        }
    }

    if step(ctx, IS_GEN3) != 0 {
        let err = step(ctx, CONNECT_FIRST_FRAME);
        if err != 0 {
            step(ctx, STOP_CALLBACK);
            step(ctx, STOP_DEPACKETIZER);
            step(ctx, INTERRUPT_RECEIVE);
            if needs_decoder(ctx, step) {
                step(ctx, INTERRUPT_DECODER);
            }
            step(ctx, JOIN_RECEIVE);
            if needs_decoder(ctx, step) {
                step(ctx, JOIN_DECODER);
            }
            step(ctx, CLOSE_RTP);
            step(ctx, CLEANUP_RENDERER);
            return step(ctx, GET_SOCKET_ERROR);
        }
    }

    let err = step(ctx, START_PING);
    if err != 0 {
        step(ctx, STOP_CALLBACK);
        step(ctx, STOP_DEPACKETIZER);
        step(ctx, INTERRUPT_RECEIVE);
        if needs_decoder(ctx, step) {
            step(ctx, INTERRUPT_DECODER);
        }
        step(ctx, JOIN_RECEIVE);
        if needs_decoder(ctx, step) {
            step(ctx, JOIN_DECODER);
        }
        step(ctx, CLOSE_RTP);
        step(ctx, CLOSE_FIRST_FRAME);
        step(ctx, CLEANUP_RENDERER);
        return err;
    }
    0
}

/// Stop preserves the established callback, worker, and socket release order.
#[no_mangle]
pub unsafe extern "C" fn pl_video_stream_stop(ctx: *mut c_void, step: Step) {
    step(ctx, STOP_CALLBACK);
    step(ctx, STOP_DEPACKETIZER);
    step(ctx, INTERRUPT_PING);
    step(ctx, INTERRUPT_RECEIVE);
    if needs_decoder(ctx, step) {
        step(ctx, INTERRUPT_DECODER);
    }
    step(ctx, SHUTDOWN_FIRST_FRAME);
    step(ctx, JOIN_PING);
    step(ctx, JOIN_RECEIVE);
    if needs_decoder(ctx, step) {
        step(ctx, JOIN_DECODER);
    }
    step(ctx, CLOSE_FIRST_FRAME);
    step(ctx, CLOSE_RTP);
    step(ctx, CLEANUP_RENDERER);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct State {
        steps: Vec<i32>,
        setup_error: i32,
        bind_error: i32,
        receive_error: i32,
        decoder_error: i32,
        first_frame_error: i32,
        ping_error: i32,
        socket_error: i32,
        decoder: bool,
        gen3: bool,
    }

    unsafe extern "C" fn record(ctx: *mut c_void, stage: i32) -> i32 {
        let s = &mut *ctx.cast::<State>();
        s.steps.push(stage);
        match stage {
            SETUP_RENDERER => s.setup_error,
            BIND_RTP => s.bind_error,
            START_RECEIVE => s.receive_error,
            START_DECODER => s.decoder_error,
            CONNECT_FIRST_FRAME => s.first_frame_error,
            START_PING => s.ping_error,
            GET_SOCKET_ERROR => s.socket_error,
            NEEDS_DECODER => i32::from(s.decoder),
            IS_GEN3 => i32::from(s.gen3),
            _ => 0,
        }
    }

    fn start(s: &mut State) -> i32 {
        unsafe { pl_video_stream_start((s as *mut State).cast(), record) }
    }

    fn stop(s: &mut State) {
        unsafe { pl_video_stream_stop((s as *mut State).cast(), record) }
    }

    #[test]
    fn renderer_setup_failure_stops_before_sockets_or_callbacks() {
        let mut s = State {
            setup_error: -3,
            ..State::default()
        };
        assert_eq!(start(&mut s), -3);
        assert_eq!(s.steps, [RESET_FIRST_FRAME, SETUP_RENDERER]);
    }

    #[test]
    fn bind_failure_cleans_renderer_without_starting_workers() {
        let mut s = State {
            bind_error: 1,
            socket_error: 8,
            ..State::default()
        };
        assert_eq!(start(&mut s), 8);
        assert_eq!(
            s.steps,
            [
                RESET_FIRST_FRAME,
                SETUP_RENDERER,
                BIND_RTP,
                CLEANUP_RENDERER,
                GET_SOCKET_ERROR
            ]
        );
    }

    #[test]
    fn receive_thread_failure_stops_and_closes_only_acquired_resources() {
        let mut s = State {
            receive_error: 9,
            ..State::default()
        };
        assert_eq!(start(&mut s), 9);
        assert_eq!(
            s.steps,
            [
                RESET_FIRST_FRAME,
                SETUP_RENDERER,
                BIND_RTP,
                START_CALLBACK,
                START_RECEIVE,
                STOP_CALLBACK,
                CLOSE_RTP,
                CLEANUP_RENDERER
            ]
        );
    }

    #[test]
    fn decoder_thread_failure_joins_receive_before_closing_socket() {
        let mut s = State {
            decoder: true,
            decoder_error: 10,
            ..State::default()
        };
        assert_eq!(start(&mut s), 10);
        assert_eq!(
            s.steps,
            [
                RESET_FIRST_FRAME,
                SETUP_RENDERER,
                BIND_RTP,
                START_CALLBACK,
                START_RECEIVE,
                NEEDS_DECODER,
                START_DECODER,
                STOP_CALLBACK,
                INTERRUPT_RECEIVE,
                JOIN_RECEIVE,
                CLOSE_RTP,
                CLEANUP_RENDERER
            ]
        );
    }

    #[test]
    fn gen3_first_frame_connect_failure_unwinds_conditionally_created_decoder() {
        let mut s = State {
            decoder: true,
            gen3: true,
            first_frame_error: 1,
            socket_error: 111,
            ..State::default()
        };
        assert_eq!(start(&mut s), 111);
        assert_eq!(
            s.steps,
            [
                RESET_FIRST_FRAME,
                SETUP_RENDERER,
                BIND_RTP,
                START_CALLBACK,
                START_RECEIVE,
                NEEDS_DECODER,
                START_DECODER,
                IS_GEN3,
                CONNECT_FIRST_FRAME,
                STOP_CALLBACK,
                STOP_DEPACKETIZER,
                INTERRUPT_RECEIVE,
                NEEDS_DECODER,
                INTERRUPT_DECODER,
                JOIN_RECEIVE,
                NEEDS_DECODER,
                JOIN_DECODER,
                CLOSE_RTP,
                CLEANUP_RENDERER,
                GET_SOCKET_ERROR
            ]
        );
    }

    #[test]
    fn ping_thread_failure_closes_legacy_socket_after_workers() {
        let mut s = State {
            decoder: false,
            gen3: true,
            ping_error: 12,
            ..State::default()
        };
        assert_eq!(start(&mut s), 12);
        assert_eq!(
            s.steps,
            [
                RESET_FIRST_FRAME,
                SETUP_RENDERER,
                BIND_RTP,
                START_CALLBACK,
                START_RECEIVE,
                NEEDS_DECODER,
                IS_GEN3,
                CONNECT_FIRST_FRAME,
                START_PING,
                STOP_CALLBACK,
                STOP_DEPACKETIZER,
                INTERRUPT_RECEIVE,
                NEEDS_DECODER,
                JOIN_RECEIVE,
                NEEDS_DECODER,
                CLOSE_RTP,
                CLOSE_FIRST_FRAME,
                CLEANUP_RENDERER
            ]
        );
    }

    #[test]
    fn direct_or_pull_renderer_start_skips_decoder_but_gen3_and_ping_run() {
        let mut s = State {
            decoder: false,
            gen3: true,
            ..State::default()
        };
        assert_eq!(start(&mut s), 0);
        assert_eq!(
            s.steps,
            [
                RESET_FIRST_FRAME,
                SETUP_RENDERER,
                BIND_RTP,
                START_CALLBACK,
                START_RECEIVE,
                NEEDS_DECODER,
                IS_GEN3,
                CONNECT_FIRST_FRAME,
                START_PING
            ]
        );
    }

    #[test]
    fn stop_orders_threads_and_resources_for_decoder_renderer() {
        let mut s = State {
            decoder: true,
            ..State::default()
        };
        stop(&mut s);
        assert_eq!(
            s.steps,
            [
                STOP_CALLBACK,
                STOP_DEPACKETIZER,
                INTERRUPT_PING,
                INTERRUPT_RECEIVE,
                NEEDS_DECODER,
                INTERRUPT_DECODER,
                SHUTDOWN_FIRST_FRAME,
                JOIN_PING,
                JOIN_RECEIVE,
                NEEDS_DECODER,
                JOIN_DECODER,
                CLOSE_FIRST_FRAME,
                CLOSE_RTP,
                CLEANUP_RENDERER
            ]
        );
    }
}
