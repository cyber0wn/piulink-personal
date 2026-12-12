package com.limelight.piulink;

import com.limelight.R;

final class SettingExplanations {
    static int forKey(String key) {
        if (key == null) return 0;
        switch (key) {
            case "checkbox_smart_display": return R.string.why_checkbox_smart_display;
            case "list_resolution": return R.string.why_list_resolution;
            case "list_fps": return R.string.why_list_fps;
            case "checkbox_auto_bitrate": return R.string.why_checkbox_auto_bitrate;
            case "list_auto_bitrate_mode": return R.string.why_list_auto_bitrate_mode;
            case "checkbox_hold_loss_quality": return R.string.why_checkbox_hold_loss_quality;
            case "checkbox_direct_invite_network": return R.string.why_checkbox_direct_invite_network;
            case "checkbox_save_metered_data": return R.string.why_checkbox_save_metered_data;
            case "seekbar_bitrate_kbps": return R.string.why_seekbar_bitrate_kbps;
            case "frame_pacing": return R.string.why_frame_pacing;
            case "checkbox_stretch_video": return R.string.why_checkbox_stretch_video;
            case "list_audio_config": return R.string.why_list_audio_config;
            case "checkbox_enable_audiofx": return R.string.why_checkbox_enable_audiofx;
            case "seekbar_deadzone": return R.string.why_seekbar_deadzone;
            case "checkbox_multi_controller": return R.string.why_checkbox_multi_controller;
            case "checkbox_usb_driver": return R.string.why_checkbox_usb_driver;
            case "checkbox_usb_bind_all": return R.string.why_checkbox_usb_bind_all;
            case "checkbox_mouse_emulation": return R.string.why_checkbox_mouse_emulation;
            case "analog_scrolling": return R.string.why_analog_scrolling;
            case "checkbox_vibrate_fallback": return R.string.why_checkbox_vibrate_fallback;
            case "seekbar_vibrate_fallback_strength": return R.string.why_seekbar_vibrate_fallback_strength;
            case "checkbox_flip_face_buttons": return R.string.why_checkbox_flip_face_buttons;
            case "checkbox_gamepad_touchpad_as_mouse": return R.string.why_checkbox_gamepad_touchpad_as_mouse;
            case "checkbox_gamepad_motion_sensors": return R.string.why_checkbox_gamepad_motion_sensors;
            case "checkbox_gamepad_motion_fallback": return R.string.why_checkbox_gamepad_motion_fallback;
            case "checkbox_touchscreen_trackpad": return R.string.why_checkbox_touchscreen_trackpad;
            case "list_touchpad_pointer_speed": return R.string.why_list_touchpad_pointer_speed;
            case "checkbox_auto_text_keyboard": return R.string.why_checkbox_auto_text_keyboard;
            case "edit_shortcut_rail_mapping": return R.string.why_edit_shortcut_rail_mapping;
            case "edit_shortcut_rail_chords": return R.string.why_edit_shortcut_rail_chords;
            case "bottom_shortcut_mode": return R.string.why_bottom_shortcut_mode;
            case "checkbox_shortcut_rail": return R.string.why_checkbox_shortcut_rail;
            case "multiselect_shortcut_rail_actions": return R.string.why_multiselect_shortcut_rail_actions;
            case "checkbox_mouse_nav_buttons": return R.string.why_checkbox_mouse_nav_buttons;
            case "checkbox_absolute_mouse_mode": return R.string.why_checkbox_absolute_mouse_mode;
            case "checkbox_local_cursor": return R.string.why_checkbox_local_cursor;
            case "checkbox_keyboard_interceptor": return R.string.why_checkbox_keyboard_interceptor;
            case "checkbox_show_onscreen_controls": return R.string.why_checkbox_show_onscreen_controls;
            case "checkbox_vibrate_osc": return R.string.why_checkbox_vibrate_osc;
            case "checkbox_only_show_L3R3": return R.string.why_checkbox_only_show_L3R3;
            case "checkbox_show_guide_button": return R.string.why_checkbox_show_guide_button;
            case "seekbar_osc_opacity": return R.string.why_seekbar_osc_opacity;
            case "checkbox_enable_sops": return R.string.why_checkbox_enable_sops;
            case "checkbox_host_audio": return R.string.why_checkbox_host_audio;
            case "checkbox_enable_pip": return R.string.why_checkbox_enable_pip;
            case "list_background_timeout": return R.string.why_list_background_timeout;
            case "show_reminder_dialogs": return R.string.why_show_reminder_dialogs;
            case "manage_reminders": return R.string.why_manage_reminders;
            case "list_languages": return R.string.why_list_languages;
            case "checkbox_small_icon_mode": return R.string.why_checkbox_small_icon_mode;
            case "checkbox_unlock_fps": return R.string.why_checkbox_unlock_fps;
            case "checkbox_reduce_refresh_rate": return R.string.why_checkbox_reduce_refresh_rate;
            case "checkbox_disable_warnings": return R.string.why_checkbox_disable_warnings;
            case "check_updates": return R.string.why_check_updates;
            case "view_logs": return R.string.why_view_logs;
            case "video_format": return R.string.why_video_format;
            case "checkbox_enable_hdr": return R.string.why_checkbox_enable_hdr;
            case "checkbox_full_range": return R.string.why_checkbox_full_range;
            case "checkbox_enable_perf_overlay": return R.string.why_checkbox_enable_perf_overlay;
            case "checkbox_enable_post_stream_toast": return R.string.why_checkbox_enable_post_stream_toast;
            case "editor_source": return R.string.why_editor_source;
            case "editor_target": return R.string.why_editor_target;
            case "editor_mods": return R.string.why_editor_mods;
            default: return 0;
        }
    }
}
