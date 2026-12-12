use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
};
use zeroize::Zeroize;

#[derive(Deserialize, Default, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: Option<String>,
    pub name: String,
    pub address: String,
    pub stream_settings: Option<StreamSettings>,
    pub display_id: Option<String>,
    #[serde(deserialize_with = "optional_metadata", default)]
    pub created_at: Option<String>,
    #[serde(deserialize_with = "optional_metadata", default)]
    pub last_connected_at: Option<String>,
    #[serde(deserialize_with = "optional_metadata", default)]
    pub recent_applications: Option<Vec<String>>,
    #[serde(deserialize_with = "optional_metadata", default)]
    pub recent_apps: Option<Vec<Application>>,
    #[serde(deserialize_with = "optional_metadata", default)]
    pub favorite_apps: Option<BTreeMap<String, BTreeSet<u32>>>,
    #[serde(default)]
    pub has_unlock_credential: bool,
}

fn optional_metadata<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    Ok(serde_json::from_value(serde_json::Value::deserialize(deserializer)?).ok())
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Application {
    pub id: Option<u32>,
    pub name: String,
}

impl Device {
    pub fn target(&self) -> &str {
        self.id.as_deref().unwrap_or(&self.address)
    }
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct StreamSettings {
    pub resolution: String,
    pub frames_per_second: u16,
    pub bitrate_kbps: u32,
    pub auto_bitrate: bool,
    pub auto_bitrate_preference: String,
    pub video_codec: String,
    pub display_mode: String,
    pub audio_configuration: String,
    pub enable_hdr: bool,
    pub desktop_mouse_mode: bool,
    pub play_audio_on_host: bool,
    pub enable_vsync: bool,
    pub share_clipboard: bool,
    #[serde(flatten)]
    pub extras: crate::profile_settings::StreamExtras,
}

impl Default for StreamSettings {
    fn default() -> Self {
        Self {
            resolution: "1920x1080".into(),
            frames_per_second: 60,
            bitrate_kbps: 20_000,
            auto_bitrate: true,
            auto_bitrate_preference: "balanced".into(),
            video_codec: "auto".into(),
            display_mode: "fullscreen".into(),
            audio_configuration: "stereo".into(),
            enable_hdr: false,
            desktop_mouse_mode: true,
            play_audio_on_host: false,
            enable_vsync: true,
            share_clipboard: true,
            extras: crate::profile_settings::StreamExtras::default(),
        }
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Display {
    pub device_id: String,
    pub name: String,
}

pub enum Action {
    LoadDevices,
    Discover,
    Save(String, String),
    #[cfg(windows)]
    Edit(String, String, String),
    SetUnlockCredential {
        id: String,
        credential: Option<zeroize::Zeroizing<String>>,
    },
    Configure(String, StreamSettings, Option<String>),
    SetAppFavorite {
        profile: uuid::Uuid,
        host_id: String,
        app_id: u32,
        favorite: bool,
    },
    Remove(String),
    Apps(String),
    Displays(String),
    Stream {
        target: String,
        app: String,
        app_id: Option<u32>,
        route_id: Option<uuid::Uuid>,
        display: Option<String>,
        settings: StreamSettings,
        privacy: bool,
        reconfigure_from: Option<crate::stream::RecoveryPeer>,
        reconfigure: Arc<crate::stream::ReconfigureControl>,
    },
    Wake(String),
    Quit(String),
}

pub enum Reply {
    Devices(Vec<Device>),
    Discovered(Vec<Device>),
    Saved(Device),
    Configured(Device),
    Removed,
    Apps {
        host_id: String,
        items: Vec<Application>,
    },
    AppFavoriteSaved {
        device: Device,
        favorite: bool,
    },
    Displays(Vec<Display>),
    StreamClosed,
    StreamRouteUnavailable(String),
    StreamInterrupted(crate::stream::RecoveryPeer),
    StreamReadyToReconfigure(crate::stream::RecoveryPeer),
    Woken,
    ClosedRemoteApp,
    Cancelled,
}

#[derive(Deserialize)]
pub struct Prompt {
    pub id: u64,
    pub kind: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub fingerprint: String,
    #[serde(default)]
    pub status: String,
    pub sequence: Option<u32>,
    pub text: Option<String>,
}

#[derive(Serialize)]
pub struct Answer {
    pub id: u64,
    pub decision: &'static str,
    pub password: Option<String>,
    pub sequence: Option<u32>,
    pub text: Option<String>,
    pub applied: bool,
}

impl Drop for Answer {
    fn drop(&mut self) {
        self.password.zeroize();
        self.text.zeroize();
    }
}

pub struct Backend;

impl Backend {
    pub fn call(
        action: Action,
        cancelled: &AtomicBool,
        prompt: impl Fn(Prompt, mpsc::Sender<Answer>) + Send + Sync,
    ) -> Result<Reply, String> {
        Self::call_with_status(action, cancelled, prompt, |_| {}, |_| {})
    }

    pub fn call_with_status(
        action: Action,
        cancelled: &AtomicBool,
        prompt: impl Fn(Prompt, mpsc::Sender<Answer>) + Send + Sync,
        status: impl Fn(String),
        activity: impl Fn(Device),
    ) -> Result<Reply, String> {
        use crate::{devices, invite, native_session};
        match &action {
            Action::LoadDevices
            | Action::Discover
            | Action::Configure(..)
            | Action::SetAppFavorite { .. }
            | Action::Remove(..)
            | Action::Wake(..) => return devices::handle(action, cancelled),
            Action::Edit(id, name, address) => return devices::edit(id, name, address, cancelled),
            Action::Save(name, address) => {
                return if address.contains("://") {
                    let route = invite::resolve(address, "", cancelled)?;
                    devices::save_invite_route(name, address, &route, cancelled)
                } else {
                    devices::save(name, address, cancelled).map_err(devices::SaveError::message)
                };
            }
            Action::SetUnlockCredential { id, credential } => {
                return devices::set_unlock_credential(
                    id,
                    credential.as_deref().map(String::as_str),
                    cancelled,
                );
            }
            Action::Apps(target) => {
                let route = devices::routes::resolve_for_stream(target, cancelled)?;
                let read_catalog = |host: &native_session::PairedHost| {
                    native_session::paired_apps(host, cancelled).map(|items| Reply::Apps {
                        host_id: host.host_id().to_ascii_lowercase(),
                        items,
                    })
                };
                let learn_mac = |host: &native_session::PairedHost| {
                    if !devices::has_mac(target) {
                        if let Some(mac) = host.read_wake_mac(Some(cancelled)) {
                            devices::remember_mac(target, &mac, cancelled);
                        }
                    }
                };
                let catalog = match &route.paired_peer {
                    Some(peer) => read_catalog(peer).inspect(|_| learn_mac(peer)),
                    None => native_session::PairedHost::discover_cancellable(
                        &route.address,
                        Some(cancelled),
                    )
                    .and_then(|peer| read_catalog(&peer).inspect(|_| learn_mac(&peer))),
                };
                return if cancelled.load(Ordering::Acquire) {
                    Ok(Reply::Cancelled)
                } else {
                    catalog
                };
            }
            Action::Displays(target) | Action::Quit(target) => {
                let (address, route) = Self::resolve(target, cancelled)?;
                let forwarded = route.as_ref().and_then(crate::invite::Route::forwarded_companion_port);
                let result = match &action {
                    Action::Displays(_) => native_session::displays(&address, forwarded).map(|displays| {
                        Reply::Displays(
                            displays
                                .into_iter()
                                .map(|display| Display {
                                    device_id: display.id,
                                    name: display.name,
                                })
                                .collect(),
                        )
                    }),
                    _ => native_session::quit(&address, cancelled).map(|()| Reply::ClosedRemoteApp),
                };
                return if cancelled.load(Ordering::Relaxed) {
                    Ok(Reply::Cancelled)
                } else {
                    result
                };
            }
            Action::Stream {
                target,
                app,
                app_id,
                route_id,
                display,
                settings,
                privacy,
                reconfigure_from,
                reconfigure,
            } => {
                let mut reconnect_to: Option<crate::stream::RecoveryPeer> = None;
                let profile_id = target.parse().ok();
                let offer_history =
                    route_id.is_none() && profile_id.is_some() && reconfigure_from.is_none();
                let resolve = || match route_id {
                    Some(id) => {
                        devices::routes::resolve_explicit_for_stream(target, *id, cancelled)
                    }
                    None => devices::routes::resolve_for_stream(target, cancelled),
                };
                for (attempt, delay) in [None, Some(2), Some(5), Some(10)].into_iter().enumerate() {
                    if cancelled.load(Ordering::Relaxed) {
                        return Ok(Reply::Cancelled);
                    }
                    if let Some(delay) = delay {
                        status(format!("连接中断，{delay} 秒后重新连接（{attempt}/3）…"));
                        if crate::stream::wait(cancelled, std::time::Duration::from_secs(delay))
                            .is_err()
                        {
                            return Ok(Reply::Cancelled);
                        }
                    }
                    let route = match resolve() {
                        Ok(endpoint) => endpoint,
                        Err(_) if cancelled.load(Ordering::Acquire) => return Ok(Reply::Cancelled),
                        Err(_) if delay.is_some() => continue,
                        Err(error) if offer_history => {
                            return Ok(Reply::StreamRouteUnavailable(error))
                        }
                        Err(error) => return Err(error),
                    };
                    if delay.is_some() {
                        status(format!("正在重新连接远端桌面（{attempt}/3）…"));
                    }
                    let result = crate::stream::run(
                        crate::stream::StreamRequest {
                            address: &route.address,
                            app,
                            app_id: reconnect_to
                                .as_ref()
                                .and_then(crate::stream::RecoveryPeer::app_id)
                                .or(*app_id),
                            display: display.as_deref(),
                            settings,
                            privacy: *privacy,
                            label: None,
                            unlock_profile: profile_id,
                            invite: route
                                .tunnel
                                .as_ref()
                                .map(crate::stream::InviteAccess::from_route),
                            auto_reconnect: true,
                            report_route_failure: offer_history || delay.is_some(),
                            reconnect_to: reconnect_to.as_ref().or(reconfigure_from.as_ref()),
                            expected_host: route.expected_host,
                            paired_route: route.paired_peer.as_ref(),
                            reconfigure: Some(reconfigure),
                            reconfigure_app_id: reconfigure_from
                                .as_ref()
                                .filter(|_| delay.is_none())
                                .and_then(crate::stream::RecoveryPeer::app_id),
                            on_progress: &|message| status(message.into()),
                            on_frame: &|app, host| {
                                if let Some(profile) = profile_id {
                                    if let Ok(device) = devices::record_activity(
                                        profile,
                                        route.route_id,
                                        host,
                                        app,
                                        cancelled,
                                    ) {
                                        activity(device);
                                    }
                                }
                            },
                        },
                        cancelled,
                        &prompt,
                    );
                    match result {
                        Ok(Reply::StreamInterrupted(peer)) => reconnect_to = Some(peer),
                        Ok(Reply::StreamRouteUnavailable(_)) if delay.is_some() => continue,
                        result => return result,
                    }
                }
                return if cancelled.load(Ordering::Relaxed) {
                    Ok(Reply::Cancelled)
                } else if offer_history {
                    Ok(Reply::StreamRouteUnavailable(
                        "自动重连已结束。请检查远端电脑和网络，或选择一条历史线路。".into(),
                    ))
                } else {
                    Err("自动重连已结束，请检查远端电脑和网络后重试。".into())
                };
            }
        }
    }

    fn resolve(
        target: &str,
        cancelled: &AtomicBool,
    ) -> Result<(String, Option<crate::invite::Route>), String> {
        crate::devices::resolve_metadata(crate::devices::target_metadata(target)?, cancelled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_profiles_retain_existing_fields_and_defaults() {
        let device: Device = serde_json::from_str(
            r#"{"id":"f2f1ef35-f9bf-4d2d-a1d5-0945b967c448","name":"客厅","address":"host.local","streamSettings":{"resolution":"1920x1200","framesPerSecond":90}}"#,
        )
        .unwrap();
        assert_eq!(device.target(), "f2f1ef35-f9bf-4d2d-a1d5-0945b967c448");
        let settings = device.stream_settings.unwrap();
        assert_eq!(settings.resolution, "1920x1200");
        assert!(settings.auto_bitrate);
    }
}
