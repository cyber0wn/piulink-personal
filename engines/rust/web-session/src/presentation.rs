use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use bytes::Bytes;
use rand::RngCore;
use serde::Deserialize;
use tokio::sync::watch;
use webrtc::api::interceptor_registry::register_default_interceptors;
use webrtc::api::media_engine::{MediaEngine, MIME_TYPE_PCMU};
use webrtc::api::setting_engine::SettingEngine;
use webrtc::api::{APIBuilder, API};
use webrtc::data_channel::RTCDataChannel;
use webrtc::interceptor::registry::Registry;
use webrtc::media::Sample;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::rtp_transceiver::rtp_codec::{
    RTCRtpCodecCapability, RTCRtpCodecParameters, RTPCodecType,
};
use webrtc::rtp_transceiver::rtp_receiver::RTCRtpReceiver;
use webrtc::track::track_local::track_local_static_sample::TrackLocalStaticSample;
use webrtc::track::track_local::TrackLocal;
use webrtc::track::track_remote::TrackRemote;

use crate::desktop::InputSink;
use crate::{notify, Decision};

pub fn voice_codec() -> RTCRtpCodecCapability {
    RTCRtpCodecCapability {
        mime_type: MIME_TYPE_PCMU.to_owned(),
        clock_rate: 8000,
        channels: 0,
        sdp_fmtp_line: String::new(),
        rtcp_feedback: Vec::new(),
    }
}

pub fn presentation_api(settings: SettingEngine) -> Result<API, String> {
    let mut engine = MediaEngine::default();
    engine
        .register_codec(
            RTCRtpCodecParameters {
                capability: voice_codec(),
                payload_type: 0,
                stats_id: String::new(),
            },
            RTPCodecType::Audio,
        )
        .map_err(|e| e.to_string())?;
    let mut registry = Registry::new();
    registry = register_default_interceptors(registry, &mut engine).map_err(|e| e.to_string())?;
    Ok(APIBuilder::new()
        .with_setting_engine(settings)
        .with_media_engine(engine)
        .with_interceptor_registry(registry)
        .build())
}

pub struct PresentationSession {
    input: Arc<dyn InputSink>,
    track: Option<Arc<TrackLocalStaticSample>>,
    state: Mutex<PresentationState>,
}

struct PresentationState {
    channel: Option<Arc<RTCDataChannel>>,
    request: String,
    grant: String,
    last_chat: Option<Instant>,
    last_request: Option<Instant>,
}

#[derive(Deserialize, Default)]
struct PresentationMessage {
    #[serde(default, rename = "type", alias = "Type")]
    kind: String,
    #[serde(default, rename = "text", alias = "Text")]
    text: String,
    #[serde(default, rename = "grant", alias = "Grant")]
    grant: String,
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn valid_chat(text: &str) -> bool {
    !text.trim().is_empty() && text.chars().count() <= 256
}

impl PresentationSession {
    #[cfg(test)]
    pub fn new_for_test(input: Arc<dyn InputSink>) -> Self {
        Self {
            input,
            track: None,
            state: Mutex::new(PresentationState {
                channel: None,
                request: String::new(),
                grant: String::new(),
                last_chat: None,
                last_request: None,
            }),
        }
    }

    pub async fn attach(
        cancel_rx: watch::Receiver<bool>,
        pc: &Arc<RTCPeerConnection>,
        input: Arc<dyn InputSink>,
    ) -> Result<Arc<Self>, String> {
        let track = Arc::new(TrackLocalStaticSample::new(
            voice_codec(),
            "voice".to_owned(),
            "piulink".to_owned(),
        ));
        let sender = pc
            .add_track(Arc::clone(&track) as Arc<dyn TrackLocal + Send + Sync>)
            .await
            .map_err(|e| e.to_string())?;
        tokio::spawn(async move {
            let mut rtcp_buf = vec![0u8; 1500];
            while sender.read(&mut rtcp_buf).await.is_ok() {}
        });

        pc.on_track(Box::new(
            move |remote: Arc<TrackRemote>, _: Arc<RTCRtpReceiver>, _| {
                let mut rx = cancel_rx.clone();
                Box::pin(async move {
                    if !remote.codec().capability.mime_type.eq_ignore_ascii_case(MIME_TYPE_PCMU) {
                        return;
                    }
                    loop {
                        tokio::select! {
                            _ = rx.changed() => {
                                if *rx.borrow() {
                                    return;
                                }
                            }
                            pkt = remote.read_rtp() => {
                                let Ok((packet, _)) = pkt else {
                                    return;
                                };
                                if !packet.payload.is_empty() && packet.payload.len() <= 480 {
                                    notify("voice", &BASE64.encode(&packet.payload));
                                }
                            }
                        }
                    }
                })
            },
        ));

        Ok(Arc::new(Self {
            input,
            track: Some(track),
            state: Mutex::new(PresentationState {
                channel: None,
                request: String::new(),
                grant: String::new(),
                last_chat: None,
                last_request: None,
            }),
        }))
    }

    fn send_channel_json(dc: Option<Arc<RTCDataChannel>>, kind: &str, value: &str) {
        if let Some(ch) = dc {
            let payload = serde_json::json!({ "kind": kind, "value": value }).to_string();
            tokio::spawn(async move {
                let _ = ch.send_text(payload).await;
            });
        }
    }

    pub fn open(&self, dc: Arc<RTCDataChannel>) {
        let ch = if let Ok(mut st) = self.state.lock() {
            st.channel = Some(Arc::clone(&dc));
            st.channel.clone()
        } else {
            None
        };
        Self::send_channel_json(ch, "control", "");
    }

    fn set_control_locked(&self, st: &mut PresentationState, grant: String) {
        st.grant = grant.clone();
        st.request.clear();
        self.input.release();
        Self::send_channel_json(st.channel.clone(), "control", &grant);
        let state = if grant.is_empty() { "view" } else { "granted" };
        notify("control", state);
    }

    pub fn disconnected(&self) {
        if let Ok(mut st) = self.state.lock() {
            self.set_control_locked(&mut st, String::new());
        }
    }

    pub fn receive(&self, data: &[u8]) {
        let Ok(msg) = serde_json::from_slice::<PresentationMessage>(data) else {
            return;
        };
        if let Ok(mut st) = self.state.lock() {
            match msg.kind.as_str() {
                "chat" => {
                    let allow = st
                        .last_chat
                        .map(|t| t.elapsed() >= Duration::from_millis(250))
                        .unwrap_or(true);
                    if valid_chat(&msg.text) && allow {
                        st.last_chat = Some(Instant::now());
                        notify("chat", &msg.text);
                    }
                }
                "request-control" => {
                    let allow = st
                        .last_request
                        .map(|t| t.elapsed() >= Duration::from_secs(3))
                        .unwrap_or(true);
                    if st.request.is_empty() && st.grant.is_empty() && allow {
                        let mut token = [0u8; 16];
                        rand::thread_rng().fill_bytes(&mut token);
                        let req = hex_encode(&token);
                        st.request = req.clone();
                        st.last_request = Some(Instant::now());
                        notify("control-request", &req);
                        return;
                    }
                    if st.request.is_empty() && st.grant.is_empty() {
                        Self::send_channel_json(st.channel.clone(), "control", "");
                    }
                }
                _ => {
                    if !st.grant.is_empty() && st.grant == msg.grant {
                        self.input.handle(data);
                    }
                }
            }
        }
    }

    pub fn command(&self, cmd: Decision) {
        let Ok(mut st) = self.state.lock() else {
            return;
        };
        match cmd.kind.as_str() {
            "chat" => {
                if valid_chat(&cmd.text) {
                    Self::send_channel_json(st.channel.clone(), "chat", &cmd.text);
                }
            }
            "control" => {
                if !cmd.id.is_empty() && cmd.id != st.request {
                    return;
                }
                if cmd.allow {
                    if st.request.is_empty() || cmd.id != st.request {
                        return;
                    }
                    let mut token = [0u8; 16];
                    rand::thread_rng().fill_bytes(&mut token);
                    self.set_control_locked(&mut st, hex_encode(&token));
                    return;
                }
                self.set_control_locked(&mut st, String::new());
            }
            _ => {}
        }
    }

    pub async fn voice(&self, audio: &[u8]) {
        if !audio.is_empty() && audio.len() <= 480 {
            if let Some(ref track) = self.track {
                let sample = Sample {
                    data: Bytes::copy_from_slice(audio),
                    duration: Duration::from_nanos((audio.len() as u64) * 1_000_000_000 / 8000),
                    ..Default::default()
                };
                let _ = track.write_sample(&sample).await;
            }
        }
    }

    #[cfg(test)]
    pub fn grant_and_request(&self) -> (String, String) {
        let st = self.state.lock().unwrap();
        (st.grant.clone(), st.request.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use webrtc::peer_connection::configuration::RTCConfiguration;

    struct TestInput {
        applied: AtomicUsize,
        released: AtomicUsize,
    }

    impl InputSink for TestInput {
        fn handle(&self, _data: &[u8]) {
            self.applied.fetch_add(1, Ordering::SeqCst);
        }
        fn release(&self) {
            self.released.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn presentation_input_requires_current_owner_grant() {
        let input = Arc::new(TestInput {
            applied: AtomicUsize::new(0),
            released: AtomicUsize::new(0),
        });
        let session = PresentationSession::new_for_test(Arc::clone(&input) as Arc<dyn InputSink>);
        let send_input = |grant: &str| {
            let msg = serde_json::json!({
                "type": "keydown",
                "code": "KeyA",
                "grant": grant,
            });
            session.receive(msg.to_string().as_bytes());
        };

        send_input("");
        session.receive(br#"{"type":"request-control"}"#);
        send_input("");
        let (_, req) = session.grant_and_request();
        session.command(Decision {
            kind: "control".into(),
            id: "wrong-request".into(),
            allow: true,
            text: String::new(),
        });
        let (grant, req_after) = session.grant_and_request();
        assert_eq!(input.applied.load(Ordering::SeqCst), 0);
        assert!(grant.is_empty());
        assert_eq!(req, req_after);
        assert!(!req.is_empty());

        session.command(Decision {
            kind: "control".into(),
            id: req,
            allow: true,
            text: String::new(),
        });
        let (grant, _) = session.grant_and_request();
        assert!(!grant.is_empty());

        send_input("");
        send_input(&grant);
        session.receive(r#"{"type":"chat","text":"不会打到主机"}"#.as_bytes());
        session.command(Decision {
            kind: "control".into(),
            id: String::new(),
            allow: false,
            text: String::new(),
        });
        send_input(&grant);
        let (grant_end, _) = session.grant_and_request();
        assert_eq!(input.applied.load(Ordering::SeqCst), 1);
        assert_eq!(input.released.load(Ordering::SeqCst), 2);
        assert!(grant_end.is_empty());
    }

    #[tokio::test]
    async fn presentation_transports_voice_over_webrtc() {
        let mut settings = SettingEngine::default();
        settings.set_include_loopback_candidate(true);
        let api = presentation_api(settings).expect("api");
        let host = Arc::new(
            api.new_peer_connection(RTCConfiguration::default())
                .await
                .expect("host pc"),
        );
        let viewer = Arc::new(
            api.new_peer_connection(RTCConfiguration::default())
                .await
                .expect("viewer pc"),
        );

        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let input = Arc::new(TestInput {
            applied: AtomicUsize::new(0),
            released: AtomicUsize::new(0),
        });
        let stage = PresentationSession::attach(cancel_rx, &host, input)
            .await
            .expect("attach");

        let mic = Arc::new(TrackLocalStaticSample::new(
            voice_codec(),
            "mic".to_owned(),
            "viewer".to_owned(),
        ));
        viewer
            .add_transceiver_from_track(Arc::clone(&mic) as Arc<dyn TrackLocal + Send + Sync>, None)
            .await
            .expect("add mic");
        viewer
            .create_data_channel("desktop", None)
            .await
            .expect("dc");

        let (voice_tx, mut voice_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(1);
        viewer.on_track(Box::new(move |track: Arc<TrackRemote>, _, _| {
            let tx = voice_tx.clone();
            Box::pin(async move {
                if let Ok((pkt, _)) = track.read_rtp().await {
                    let _ = tx.send(pkt.payload.to_vec()).await;
                }
            })
        }));

        let offer = viewer.create_offer(None).await.expect("offer");
        let mut gather_v = viewer.gathering_complete_promise().await;
        viewer.set_local_description(offer).await.expect("set v local");
        let _ = gather_v.recv().await;

        host.set_remote_description(viewer.local_description().await.unwrap())
            .await
            .expect("set h remote");
        let answer = host.create_answer(None).await.expect("answer");
        let mut gather_h = host.gathering_complete_promise().await;
        host.set_local_description(answer).await.expect("set h local");
        let _ = gather_h.recv().await;

        viewer
            .set_remote_description(host.local_description().await.unwrap())
            .await
            .expect("set v remote");

        let audio = vec![0x42u8; 160];
        let mut interval = tokio::time::interval(Duration::from_millis(20));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => panic!("viewer did not receive voice packet"),
                _ = interval.tick() => {
                    stage.voice(&audio).await;
                }
                got = voice_rx.recv() => {
                    assert_eq!(got.expect("voice payload"), audio);
                    break;
                }
            }
        }
        let _ = host.close().await;
        let _ = viewer.close().await;
    }
}
