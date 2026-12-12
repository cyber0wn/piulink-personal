#!/bin/bash
# Verify the Rust receiver is linked into the actual iOS application.
set -euo pipefail

app=${1:?Usage: verify-rust-link.sh PiuLink.app}
executable=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$app/Info.plist")
symbols=$(xcrun nm -gUj "$app/$executable")
for symbol in _pl_video_recover _pl_audio_recover _pl_frame_stage _pl_block_readiness _pl_nal_fragment_policy _pl_rtsp_parse _pl_client_opus_sdp \
              _pl_android_stream_mode_choices _pl_android_pinch_classify _pl_mobile_read_display_inventory_at _pl_mobile_mac_session_displays \
              _pl_mobile_windows_session_display \
              _pl_mobile_prepare_desktop_on_display_at _pl_mobile_abort_desktop_at \
              _pl_mobile_read_pinned_server_info _pl_mobile_authorize_device_at _pl_tunnel_start_invite \
              _pl_mobile_send_file _pl_tunnel_file_transfer_port \
              _pl_client_engine_start_with_bitrate _pl_client_engine_register_callbacks _pl_client_engine_interrupt \
              _pl_client_engine_request_idr _pl_client_engine_direct_lan_route _pl_client_engine_verified_lan_route \
              _pl_client_engine_host_feature_flags _pl_client_engine_send_pen _pl_client_engine_send_controller_arrival \
              _pl_client_engine_send_controller_battery _pl_client_engine_send_controller_motion \
              _pl_client_engine_send_controller_touch; do
  if ! grep -Fxq "$symbol" <<< "$symbols"; then
    echo "Missing Rust receiver symbol $symbol in $app/$executable" >&2
    exit 1
  fi
done
