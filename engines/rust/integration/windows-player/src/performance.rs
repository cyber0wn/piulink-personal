use piulink_windows_player::{BitrateSample, Codec, VideoProfile};

#[derive(Clone, Copy, Default)]
pub struct Performance {
    pub profile: Option<VideoProfile>,
    pub sample: Option<BitrateSample>,
}

impl Performance {
    pub fn lines(self, width: u32, height: u32) -> [String; 4] {
        let heading = match self.profile {
            Some(profile) => {
                let codec = match profile.codec() {
                    Codec::H264 => "H.264",
                    Codec::Hevc => "HEVC",
                    Codec::Av1 => "AV1",
                };
                let range = if profile.bit_depth() == 10 {
                    "HDR"
                } else {
                    "SDR"
                };
                let chroma = if profile.packed_444().is_some() {
                    "  ·  4:4:4"
                } else {
                    ""
                };
                format!("{width} × {height}  ·  {codec}  ·  {range}{chroma}")
            }
            None => format!("{width} × {height}"),
        };
        let Some(sample) = self.sample else {
            return [
                heading,
                "正在采集串流数据…".into(),
                String::new(),
                String::new(),
            ];
        };
        let display = number(sample.rendered_fps, "");
        let loss = number(sample.network_loss_percent, "%");
        let rtt = sample
            .rtt_ms
            .map_or_else(|| "—".into(), |ms| format!("{ms} ms"));
        let host = number(sample.host_ms, " ms");
        let decode = number(sample.decode_ms, " ms");
        let render = number(sample.render_ms, " ms");
        [
            heading,
            format!("接收 {:.1} / 显示 {display} FPS", sample.received_fps),
            format!(
                "{:.2} Mb/s  ·  帧丢失 {loss}  ·  RTT {rtt}",
                f64::from(sample.received_kbps) / 1000.0
            ),
            format!("主机 {host}  ·  解码 {decode}  ·  绘制 {render}"),
        ]
    }
}

fn number(value: Option<f32>, unit: &str) -> String {
    value.map_or_else(|| "—".into(), |value| format!("{value:.1}{unit}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn performance_uses_decoded_dimensions_and_keeps_missing_counters_unknown() {
        let mut info = Performance {
            profile: Some(VideoProfile::Av144410),
            ..Default::default()
        };
        assert_eq!(
            info.lines(1280, 800)[0],
            "1280 × 800  ·  AV1  ·  HDR  ·  4:4:4"
        );
        assert_eq!(info.lines(1280, 800)[1], "正在采集串流数据…");
        info.sample = Some(BitrateSample {
            received_kbps: 14_920,
            received_fps: 59.8,
            rendered_fps: Some(57.2),
            network_loss_percent: Some(2.0),
            host_ms: None,
            decode_ms: Some(2.5),
            render_ms: Some(0.8),
            rtt_ms: Some(21),
            ..Default::default()
        });
        let lines = info.lines(1920, 1080);
        assert_eq!(lines[0], "1920 × 1080  ·  AV1  ·  HDR  ·  4:4:4");
        assert_eq!(lines[1], "接收 59.8 / 显示 57.2 FPS");
        assert_eq!(lines[2], "14.92 Mb/s  ·  帧丢失 2.0%  ·  RTT 21 ms");
        assert_eq!(lines[3], "主机 —  ·  解码 2.5 ms  ·  绘制 0.8 ms");
    }
}
