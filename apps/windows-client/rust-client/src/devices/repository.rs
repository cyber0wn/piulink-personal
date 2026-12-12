use super::{check_cancelled, routes::History, validate_settings, Endpoint, TargetMetadata};
use crate::commands::{Application, Device, StreamSettings};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Write},
    os::windows::fs::OpenOptionsExt,
    path::PathBuf,
    sync::atomic::AtomicBool,
    thread,
    time::Duration,
};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::{ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION},
    Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ},
};
use zeroize::Zeroizing;

const INVALID: &str = "已保存的设备列表包含无效数据。";
pub(super) const MISSING: &str = "找不到已保存的设备。";

#[derive(Deserialize, Serialize)]
#[serde(transparent)]
pub(super) struct Profile(Map<String, Value>);

impl Profile {
    pub(super) fn new(
        name: &str,
        address: &str,
        invite: Option<&str>,
        mac: Option<&str>,
    ) -> Result<Self, String> {
        let Value::Object(record) = json!({
            "id": Uuid::new_v4().to_string(),
            "name": name,
            "address": address,
            "createdAt": now()?,
            "lastConnectedAt": null,
            "streamSettings": null,
            "displayId": null,
            "recentApplications": null,
            "macAddress": mac,
            "inviteLink": invite,
            "accessHostKey": null,
        }) else {
            unreachable!()
        };
        Ok(Self(record))
    }

    pub(super) fn id(&self) -> Option<Uuid> {
        self.string("id")?.parse().ok()
    }

    pub(super) fn string(&self, key: &str) -> Option<&str> {
        self.0.get(key)?.as_str()
    }

    pub(super) fn device(&self) -> Result<Device, String> {
        // Deserialize only the public device fields. Invite credentials are never returned to the UI.
        let fields = self.0.iter().map(|(key, value)| (key.as_str(), value));
        let mut device = Device::deserialize(serde::de::value::MapDeserializer::new(fields))
            .map_err(|_| INVALID.to_owned())?;
        device.has_unlock_credential = self.id().is_some_and(super::unlock_store::has);
        Ok(device)
    }

    pub(super) fn target_metadata(&self) -> Result<TargetMetadata, String> {
        Ok(TargetMetadata {
            raw_address: self.device()?.address,
            invite_link: self
                .string("inviteLink")
                .filter(|value| !value.trim().is_empty())
                .map(|value| Zeroizing::new(value.to_owned())),
            expected_host: History::load(self)?.expected_host(),
        })
    }

    pub(super) fn save_history(&mut self, history: &History) -> Result<(), String> {
        let record = serde_json::to_value(history).map_err(|_| INVALID.to_owned())?;
        self.0.insert("connectionRoutes".into(), record);
        Ok(())
    }

    pub(super) fn select_route(&mut self, address: &str, invitation: Option<&str>) {
        self.0.insert("address".into(), json!(address));
        self.0.insert("inviteLink".into(), json!(invitation));
    }

    pub(super) fn value(&self, key: &str) -> &Value {
        self.0.get(key).unwrap_or(&Value::Null)
    }

    pub(super) fn configure(&mut self, settings: &StreamSettings) {
        let mut stream = match self.0.remove("streamSettings") {
            Some(Value::Object(stream)) => stream,
            _ => Map::new(),
        };
        let Value::Object(values) = json!({
            "resolution": settings.resolution,
            "framesPerSecond": settings.frames_per_second,
            "bitrateKbps": settings.bitrate_kbps,
            "autoBitrate": settings.auto_bitrate,
            "autoBitratePreference": settings.auto_bitrate_preference,
            "videoCodec": settings.video_codec,
            "displayMode": settings.display_mode,
            "audioConfiguration": settings.audio_configuration,
            "enableHdr": settings.enable_hdr,
            "desktopMouseMode": settings.desktop_mouse_mode,
            "playAudioOnHost": settings.play_audio_on_host,
            "enableVsync": settings.enable_vsync,
            "shareClipboard": settings.share_clipboard,
        }) else {
            unreachable!()
        };
        stream.extend(values);
        if let Ok(Value::Object(values)) = serde_json::to_value(&settings.extras) {
            stream.extend(values);
        }
        self.0
            .insert("streamSettings".into(), Value::Object(stream));
    }

    pub(super) fn set_display(&mut self, display: Option<String>) {
        self.0.insert("displayId".into(), json!(display));
    }

    pub(super) fn record_activity(&mut self, app: Application, stamp: &str) {
        const MAX_RECENT: usize = 32;
        let mut recent: Vec<Application> = serde_json::from_value(self.value("recentApps").clone())
            .unwrap_or_else(|_| {
                serde_json::from_value::<Vec<String>>(self.value("recentApplications").clone())
                    .unwrap_or_default()
                    .into_iter()
                    .map(|name| Application { id: None, name })
                    .collect()
            });
        recent.retain(|previous| match (app.id, previous.id) {
            (Some(selected), Some(other)) => selected != other,
            _ => app.name.to_lowercase() != previous.name.to_lowercase(),
        });
        recent.insert(0, app);
        recent.truncate(MAX_RECENT);
        let mut distinct = HashSet::new();
        let legacy: Vec<_> = recent
            .iter()
            .filter_map(|app| {
                distinct
                    .insert(app.name.to_lowercase())
                    .then_some(app.name.as_str())
            })
            .collect();
        self.0.insert("lastConnectedAt".into(), json!(stamp));
        self.0.insert("recentApplications".into(), json!(legacy));
        self.0.insert("recentApps".into(), json!(recent));
    }

    pub(super) fn edit(&mut self, name: &str, address: &str, host_changed: bool) {
        self.0.insert("name".into(), json!(name));
        self.0.insert("address".into(), json!(address));
        if host_changed {
            self.0.insert("macAddress".into(), Value::Null);
        }
    }

    pub(super) fn set_mac(&mut self, mac: &str) {
        self.0.insert("macAddress".into(), json!(mac));
    }

    fn set_app_favorite(
        &mut self,
        host_id: &str,
        app_id: u32,
        favorite: bool,
    ) -> Result<(), String> {
        if app_id == 0 || host_id.trim().is_empty() || host_id.len() > 128 {
            return Err("请选择有有效编号的远端应用。".into());
        }
        if self
            .target_metadata()?
            .expected_host
            .is_some_and(|expected| host_id.parse::<Uuid>().ok() != Some(expected))
        {
            return Err(super::routes::WRONG_HOST.into());
        }
        let mut by_host = self.device()?.favorite_apps.unwrap_or_default();
        let host_id = host_id.to_ascii_lowercase();
        if favorite {
            by_host.entry(host_id).or_default().insert(app_id);
        } else if let Some(app_ids) = by_host.get_mut(&host_id) {
            app_ids.remove(&app_id);
            if app_ids.is_empty() {
                by_host.remove(&host_id);
            }
        }
        self.0.insert("favoriteApps".into(), json!(by_host));
        Ok(())
    }
}

pub(super) fn now() -> Result<String, String> {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .map_err(|_| "无法生成设备记录的时间。".into())
}

pub(super) fn find<'a>(
    profiles: &'a [Profile],
    target: &str,
) -> Result<Option<&'a Profile>, String> {
    if target.trim().is_empty() || target.starts_with('-') {
        return Err("请选择已保存的设备或输入网络地址。".into());
    }
    if let Ok(id) = target.parse::<Uuid>() {
        return profiles
            .iter()
            .find(|profile| profile.id() == Some(id))
            .map(Some)
            .ok_or(MISSING.into());
    }
    let mut matches = profiles.iter().filter(|profile| {
        ["name", "address"]
            .into_iter()
            .filter_map(|key| profile.string(key))
            .any(|value| {
                value.eq_ignore_ascii_case(target) || value.to_lowercase() == target.to_lowercase()
            })
    });
    let first = matches.next();
    if matches.next().is_some() {
        Err("有多台设备匹配该名称或地址。请从设备列表选择。".into())
    } else {
        Ok(first)
    }
}

pub(super) struct Repository(PathBuf);

impl Repository {
    #[cfg(test)]
    pub(super) fn for_test(path: PathBuf) -> Self {
        Self(path)
    }

    pub(super) fn local() -> Result<Self, String> {
        let local = std::env::var_os("LOCALAPPDATA")
            .filter(|path| !path.is_empty())
            .ok_or("无法找到 Windows 本地应用数据目录。")?;
        Ok(Self(
            PathBuf::from(local)
                .join("ATIPiu Labs")
                .join("PiuLink Client")
                .join("hosts.json"),
        ))
    }

    pub(super) fn load(&self) -> Result<Vec<Profile>, String> {
        let file = match OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .open(&self.0)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(storage_error(error)),
        };
        let profiles: Vec<Profile> =
            serde_json::from_reader(BufReader::new(file)).map_err(|_| INVALID.to_owned())?;
        validate(&profiles)?;
        Ok(profiles)
    }

    pub(super) fn mutate<T>(
        &self,
        cancelled: &AtomicBool,
        change: impl FnOnce(&mut Vec<Profile>) -> Result<T, String>,
    ) -> Result<T, String> {
        self.mutate_with(cancelled, change)
    }

    pub(super) fn set_app_favorite(
        &self,
        profile_id: Uuid,
        host_id: &str,
        app_id: u32,
        favorite: bool,
        cancelled: &AtomicBool,
    ) -> Result<Device, String> {
        self.mutate(cancelled, |profiles| {
            let profile = profiles
                .iter_mut()
                .find(|record| record.id() == Some(profile_id))
                .ok_or(MISSING)?;
            profile.set_app_favorite(host_id, app_id, favorite)?;
            profile.device()
        })
    }

    pub(super) fn mutate_with<T, E: From<String>>(
        &self,
        cancelled: &AtomicBool,
        change: impl FnOnce(&mut Vec<Profile>) -> Result<T, E>,
    ) -> Result<T, E> {
        let parent = self
            .0
            .parent()
            .ok_or_else(|| "无法找到设备列表创建目录。".to_owned())?;
        fs::create_dir_all(parent).map_err(storage_error)?;
        let _writer = self.lock(cancelled)?;
        let mut profiles = self.load()?;
        let result = change(&mut profiles)?;
        validate(&profiles)?;
        check_cancelled(cancelled)?;
        let path = parent.join(format!("hosts-{}.tmp", Uuid::new_v4().simple()));
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .share_mode(0)
            .open(&path)
            .map_err(storage_error)?;
        let temp = PendingFile(path);
        let write_result = serde_json::to_writer_pretty(&mut file, &profiles)
            .map_err(|_| "无法写入设备列表。".to_owned())
            .and_then(|()| file.write_all(b"\n").map_err(storage_error))
            .and_then(|()| file.sync_all().map_err(storage_error));
        drop(file);
        write_result?;
        check_cancelled(cancelled)?;
        fs::rename(&temp.0, &self.0).map_err(storage_error)?;
        Ok(result)
    }

    fn lock(&self, cancelled: &AtomicBool) -> Result<File, String> {
        let path = self.0.with_extension("json.lock");
        for attempt in 0..=60 {
            check_cancelled(cancelled)?;
            match OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(&path)
            {
                Ok(file) => return Ok(file),
                Err(err) if attempt < 60 && is_lock_contention(&err) => {
                    thread::sleep(Duration::from_millis(50))
                }
                Err(err) => return Err(storage_error(err)),
            }
        }
        unreachable!("the last lock attempt returns its result")
    }
}

struct PendingFile(PathBuf);

impl Drop for PendingFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn validate(profiles: &[Profile]) -> Result<(), String> {
    let mut ids = HashSet::new();
    for profile in profiles {
        let Some(id) = profile.id().filter(|id| !id.is_nil()) else {
            return Err(INVALID.into());
        };
        let device = profile.device()?;
        if !ids.insert(id)
            || device.name.trim().is_empty()
            || Endpoint::parse_persisted(&device.address).is_err()
        {
            return Err(INVALID.into());
        }
        if let Some(settings) = device.stream_settings {
            validate_settings(&settings).map_err(|_| INVALID.to_owned())?;
        }
        History::load(profile).map_err(|_| INVALID.to_owned())?;
    }
    Ok(())
}

fn is_lock_contention(error: &io::Error) -> bool {
    error.raw_os_error().is_some_and(|code| {
        code as u32 == ERROR_SHARING_VIOLATION || code as u32 == ERROR_LOCK_VIOLATION
    })
}

fn storage_error(error: io::Error) -> String {
    format!("无法访问设备列表（{error}）。")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    struct FixtureDirectory(PathBuf);

    impl FixtureDirectory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("piulink-device-test-{}", Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn repository(&self) -> Repository {
            Repository(self.0.join("hosts.json"))
        }
    }

    impl Drop for FixtureDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_file(self.0.join("hosts.json"));
            let _ = fs::remove_file(self.0.join("hosts.json.lock"));
            let _ = fs::remove_dir(&self.0);
        }
    }

    #[test]
    fn merges_config_preserving_invite_and_windows_profile_fields() {
        let directory = FixtureDirectory::new();
        let repository = directory.repository();
        let profile = json!({
            "id": "2ada6f80-d8de-4aa3-9dda-6d586923f155",
            "name": "Desk",
            "address": "192.168.1.10",
            "createdAt": "2025-11-12T09:42:37.9277600+00:00",
            "displayId": "physical-panel",
            "inviteLink": "fixture-invite",
            "accessHostKey": "fixture-host-key",
            "macAddress": "00:11:22:33:44:55",
            "streamSettings": {"framesPerSecond": 120, "enableYuv444": true, "extraSetting": "custom"},
            "recentApplications": ["Game"],
            "extension": {"unsupportedByThisClient": true}
        });
        fs::write(
            &repository.0,
            serde_json::to_vec(&[profile.clone()]).unwrap(),
        )
        .unwrap();
        repository
            .mutate(&AtomicBool::new(false), |profiles| {
                let mut settings = profiles[0].device()?.stream_settings.unwrap();
                assert_eq!(settings.frames_per_second, 120);
                assert!(settings.extras.enable_yuv444);
                settings.frames_per_second = 90;
                profiles[0].configure(&settings);
                Ok(())
            })
            .unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&repository.0).unwrap()).unwrap();
        let saved = &saved[0];
        for field in [
            "id",
            "name",
            "address",
            "createdAt",
            "displayId",
            "inviteLink",
            "accessHostKey",
            "macAddress",
            "recentApplications",
            "extension",
        ] {
            assert_eq!(saved[field], profile[field], "{field}");
        }
        assert_eq!(saved["streamSettings"]["framesPerSecond"], 90);
        assert_eq!(saved["streamSettings"]["enableYuv444"], true);
        assert_eq!(saved["streamSettings"]["extraSetting"], "custom");

        repository
            .mutate(&AtomicBool::new(false), |profiles| {
                profiles[0].set_display(None);
                Ok(())
            })
            .unwrap();
        let reloaded = repository.load().unwrap();
        assert!(reloaded[0].device().unwrap().display_id.is_none());
        assert_eq!(reloaded[0].string("inviteLink"), Some("fixture-invite"));
    }

    #[test]
    fn favorites_persist_by_profile_and_authenticated_host_without_overwriting_other_data() {
        let directory = FixtureDirectory::new();
        let repository = directory.repository();
        let profile = Profile::new("Desk", "desk.local", None, None).unwrap();
        let profile_id = profile.id().unwrap();
        let other = Profile::new("Other", "other.local", None, None).unwrap();
        let first_host = "a919bc28-81a2-4a98-924b-3ef422fb4fac";
        let second_host = "94308de0-2e55-4bca-b9ea-040741cdcd4a";
        fs::write(
            &repository.0,
            serde_json::to_vec(&[profile, other]).unwrap(),
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        for (host, app, favorite) in [
            (first_host.to_ascii_uppercase(), 7, true),
            (first_host.to_string(), 7, true),
            (second_host.to_string(), 7, true),
            (first_host.to_string(), 9, true),
            (first_host.to_string(), 7, false),
        ] {
            repository
                .set_app_favorite(profile_id, &host, app, favorite, &cancel)
                .unwrap();
        }
        let profiles = repository.load().unwrap();
        let saved = profiles[0].device().unwrap();
        let favorites = saved.favorite_apps.unwrap();
        assert_eq!(favorites[first_host], [9].into());
        assert_eq!(favorites[second_host], [7].into());
        assert!(profiles[1].device().unwrap().favorite_apps.is_none());
        assert_eq!(saved.address, "desk.local");
        let bytes = fs::read(&repository.0).unwrap();
        let cancelled = AtomicBool::new(true);
        assert!(repository
            .set_app_favorite(profile_id, first_host, 9, false, &cancelled)
            .is_err());
        assert_eq!(fs::read(&repository.0).unwrap(), bytes);
    }

    #[test]
    fn stream_history_preserves_legacy_names_and_keeps_same_named_ids_distinct() {
        let mut profile = Profile::new("Desk", "desk.local", None, None).unwrap();
        profile
            .0
            .insert("recentApplications".into(), json!(["Older app", "Game"]));
        let stamp = "2026-12-03T00:00:00Z";
        for (id, name) in [(1, "Game"), (2, "Game"), (1, "Renamed game")] {
            profile.record_activity(
                Application {
                    id: Some(id),
                    name: name.into(),
                },
                stamp,
            );
        }
        let device = profile.device().unwrap();
        assert_eq!(device.last_connected_at.as_deref(), Some(stamp));
        let apps = device.recent_apps.unwrap();
        assert_eq!(
            apps.iter().map(|app| app.id).collect::<Vec<_>>(),
            vec![Some(1), Some(2), None]
        );
        assert_eq!(
            device.recent_applications.unwrap(),
            ["Renamed game", "Game", "Older app"]
        );
        assert_eq!(device.address, "desk.local");
    }

    #[test]
    fn windows_writer_lock_serializes_mutations_and_keeps_snapshots_readable() {
        let directory = FixtureDirectory::new();
        let repository = directory.repository();
        let cancelled = AtomicBool::new(false);
        repository
            .mutate(&cancelled, |profiles| {
                profiles.push(Profile::new("First", "desk.local", None, None)?);
                Ok(())
            })
            .unwrap();
        // This is the same sharing mode the .NET UI uses for concurrent readers.
        let snapshot = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .open(&repository.0)
            .unwrap();
        thread::scope(|scope| {
            for suffix in 1..=8 {
                let (repository, cancelled) = (&repository, &cancelled);
                scope.spawn(move || {
                    repository
                        .mutate(cancelled, |profiles| {
                            profiles.push(Profile::new(
                                "Desk",
                                &format!("pc{suffix}.local"),
                                None,
                                None,
                            )?);
                            Ok(())
                        })
                        .unwrap();
                });
            }
        });
        let previous: Vec<Profile> = serde_json::from_reader(BufReader::new(snapshot)).unwrap();
        assert_eq!(previous.len(), 1);
        assert_eq!(repository.load().unwrap().len(), 9);
    }

    #[test]
    fn cancelled_mutation_leaves_original_store_intact() {
        let directory = FixtureDirectory::new();
        let repository = directory.repository();
        let cancelled = AtomicBool::new(false);
        fs::write(&repository.0, b"[]").unwrap();
        assert!(repository
            .mutate(&cancelled, |profiles| {
                profiles.push(Profile::new("Desk", "desk.local", None, None)?);
                cancelled.store(true, Ordering::Release);
                Ok(())
            })
            .is_err());
        assert_eq!(fs::read(&repository.0).unwrap(), b"[]");
    }
}
