#[repr(i32)]
enum RouteAction {
    Unavailable = 0,
    CaptureLive = 1,
    PrepareTopology = 2,
    ToggleExclusive = 3,
}

#[no_mangle]
pub extern "C" fn pl_android_display_route_action(
    virtual_target: bool,
    captured: bool,
    exclusive: bool,
    super_screen_profile: bool,
    active: bool,
    live_supported: bool,
    protected_session: bool,
) -> i32 {
    let action = if virtual_target {
        if !captured && protected_session {
            RouteAction::PrepareTopology
        } else {
            RouteAction::Unavailable
        }
    } else if captured {
        if protected_session {
            RouteAction::ToggleExclusive
        } else {
            RouteAction::Unavailable
        }
    } else if exclusive || super_screen_profile {
        if protected_session {
            RouteAction::PrepareTopology
        } else {
            RouteAction::Unavailable
        }
    } else if active && live_supported {
        RouteAction::CaptureLive
    } else {
        RouteAction::Unavailable
    };
    action as i32
}

fn resolution_choices(
    display: [i32; 2],
    display_hz: i32,
    video: [i32; 2],
    candidates: &[[i32; 4]],
    output: &mut [i32],
) -> usize {
    let (selected, output) = output.split_first_mut().expect("selected index");
    *selected = -1;
    let mut sizes = std::collections::HashSet::new();
    let mut count = 0;
    for &[width, height, hz, decoder_supports] in candidates {
        let size = [width, height];
        if hz != display_hz
            || width <= 0
            || height <= 0
            || width % 2 != 0
            || height % 2 != 0
            || decoder_supports != 1
            || !sizes.insert(size)
        {
            continue;
        }
        if size == display && size == video {
            *selected = count as i32;
        }
        output[count * 2..count * 2 + 2].copy_from_slice(&size);
        count += 1;
    }
    1 + count * 2
}

/// Written values consist of the selected index (-1 for a desktop/video mismatch)
/// followed by consecutive resolution pairs.
///
/// # Safety
/// Candidates must point to count readable [width, height, Hz, decoder supports] records.
/// Output must point to 1 + 2 * count writable integers and must not overlap candidates.
#[no_mangle]
pub unsafe extern "C" fn pl_android_resolution_choices(
    display_width: i32,
    display_height: i32,
    display_hz: i32,
    video_width: i32,
    video_height: i32,
    candidates: *const [i32; 4],
    count: usize,
    output: *mut i32,
) -> usize {
    let candidates = std::slice::from_raw_parts(candidates, count);
    let output = std::slice::from_raw_parts_mut(output, 1 + 2 * count);
    resolution_choices(
        [display_width, display_height],
        display_hz,
        [video_width, video_height],
        candidates,
        output,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolutions_follow_host_order_and_match_display_refresh_and_decoder() {
        let candidates = [
            [1920, 1080, 60, 1],
            [3840, 2160, 60, 0],
            [2560, 1440, 120, 1],
            [1280, 720, 60, 1],
            [1920, 1080, 60, 1],
            [1279, 720, 60, 1],
            [0, 720, 60, 1],
        ];
        let mut output = [0; 15];
        let written = resolution_choices([1280, 720], 60, [1280, 720], &candidates, &mut output);
        assert_eq!(&output[..written], &[1, 1920, 1080, 1280, 720]);
    }

    #[test]
    fn resolution_is_selectable_again_when_desktop_and_video_disagree() {
        let mut output = [0; 3];
        let written = resolution_choices(
            [1920, 1080],
            120,
            [1280, 720],
            &[[1920, 1080, 120, 1]],
            &mut output,
        );
        assert_eq!(&output[..written], &[-1, 1920, 1080]);
    }

    #[test]
    fn empty_resolution_choices_keep_the_unselected_marker() {
        let mut output = [0];
        let written = resolution_choices([1920, 1080], 60, [1920, 1080], &[], &mut output);
        assert_eq!(&output[..written], &[-1]);
    }

    #[test]
    fn uses_live_capture_for_another_active_physical_display() {
        assert_eq!(
            pl_android_display_route_action(false, false, false, false, true, true, true),
            1
        );
        assert_eq!(
            pl_android_display_route_action(false, false, false, false, false, true, true),
            0
        );
        assert_eq!(
            pl_android_display_route_action(false, false, false, false, true, false, true),
            0
        );
    }

    #[test]
    fn super_screen_requires_a_protected_topology_transition() {
        assert_eq!(
            pl_android_display_route_action(true, false, false, false, false, true, true),
            2
        );
        assert_eq!(
            pl_android_display_route_action(true, false, false, false, true, true, false),
            0
        );
        assert_eq!(
            pl_android_display_route_action(true, true, true, true, true, true, true),
            0
        );
        assert_eq!(
            pl_android_display_route_action(false, false, true, true, false, true, true),
            2
        );
        assert_eq!(
            pl_android_display_route_action(false, false, false, true, true, true, true),
            2
        );
        assert_eq!(
            pl_android_display_route_action(false, false, true, true, true, true, false),
            0
        );
    }

    #[test]
    fn only_the_captured_physical_display_can_toggle_exclusivity() {
        assert_eq!(
            pl_android_display_route_action(false, true, false, false, true, true, true),
            3
        );
        assert_eq!(
            pl_android_display_route_action(false, true, true, false, true, true, true),
            3
        );
        assert_eq!(
            pl_android_display_route_action(false, true, false, false, true, true, false),
            0
        );
    }
}
