use super::{
    network,
    repository::{self, Profile, Repository},
    Endpoint, Invite, TargetMetadata,
};
use crate::commands::{Device, StreamSettings};
use serde::Serialize;
use std::sync::atomic::AtomicBool;
use uuid::Uuid;
use zeroize::Zeroizing;

pub(crate) enum Error {
    Usage(String),
    Operation(String),
}

impl From<String> for Error {
    fn from(error: String) -> Self {
        Self::Operation(error)
    }
}

pub(crate) struct Target {
    pub metadata: TargetMetadata,
    pub device: Option<Device>,
    mac: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PublicProfile {
    pub id: String,
    pub name: String,
    pub address: String,
    created_at: Option<String>,
    last_connected_at: Option<String>,
    stream_settings: Option<StreamSettings>,
    display_id: Option<String>,
    recent_applications: Option<Vec<String>>,
    mac_address: Option<String>,
}

pub(crate) fn target(input: &str) -> Result<Target, Error> {
    if input.trim().is_empty() || input.starts_with('-') {
        return Err(Error::Usage(
            "Choose a saved Host or supply a network address.".into(),
        ));
    }
    if input.trim().contains("://") {
        Invite::parse(input).map_err(Error::Usage)?;
        return Ok(Target {
            metadata: TargetMetadata {
                raw_address: String::new(),
                invite_link: Some(Zeroizing::new(input.trim().to_owned())),
                expected_host: None,
            },
            device: None,
            mac: None,
        });
    }
    let profiles = Repository::local()?.load()?;
    if let Some(profile) = repository::find(&profiles, input).map_err(Error::Usage)? {
        return Ok(Target {
            metadata: profile.target_metadata()?,
            device: Some(profile.device()?),
            mac: profile.string("macAddress").map(str::to_owned),
        });
    }
    let endpoint = Endpoint::parse(input).map_err(Error::Usage)?;
    Ok(Target {
        metadata: TargetMetadata {
            raw_address: endpoint.moonlight_target(),
            invite_link: None,
            expected_host: None,
        },
        device: None,
        mac: None,
    })
}

pub(crate) fn hosts() -> Result<Vec<PublicProfile>, String> {
    Repository::local()?
        .load()?
        .iter()
        .map(public_profile)
        .collect()
}

fn public_profile(profile: &Profile) -> Result<PublicProfile, String> {
    let device = profile.device()?;
    let recent_applications = profile
        .value("recentApplications")
        .as_array()
        .and_then(|apps| {
            apps.iter()
                .map(|app| app.as_str().map(str::to_owned))
                .collect()
        });
    Ok(PublicProfile {
        id: profile
            .id()
            .ok_or("已保存的设备列表包含无效数据。")?
            .to_string(),
        name: device.name,
        address: device.address,
        created_at: profile.string("createdAt").map(str::to_owned),
        last_connected_at: profile.string("lastConnectedAt").map(str::to_owned),
        stream_settings: device.stream_settings,
        display_id: device.display_id,
        recent_applications,
        mac_address: profile.string("macAddress").map(str::to_owned),
    })
}

pub(crate) fn configure(
    id: Uuid,
    cancel: &AtomicBool,
    options: impl FnOnce(&Device) -> Result<(StreamSettings, Option<String>), String>,
) -> Result<Device, Error> {
    Repository::local()?.mutate_with(cancel, |profiles| {
        let profile = profiles
            .iter_mut()
            .find(|profile| profile.id() == Some(id))
            .ok_or_else(missing)?;
        let (settings, display) = options(&profile.device()?).map_err(Error::Usage)?;
        profile.configure(&settings);
        if let Some(display) = display {
            profile.set_display(Some(display));
        }
        Ok(profile.device()?)
    })
}

pub(crate) fn remove(id: Uuid, cancel: &AtomicBool) -> Result<(), Error> {
    super::handle(crate::commands::Action::Remove(id.to_string()), cancel)
        .map(|_| ())
        .map_err(|error| if error == repository::MISSING { missing() } else { Error::Operation(error) })
}

fn missing() -> Error {
    Error::Usage("No saved Host has that profile ID.".into())
}

pub(crate) fn wake(
    target: Target,
    supplied_mac: Option<&str>,
    cancel: &AtomicBool,
) -> Result<(), Error> {
    let mac = supplied_mac
        .or(target.mac.as_deref())
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            Error::Usage(
                "Supply a MAC address or choose a saved Host with a known MAC address.".into(),
            )
        })?;
    if network::magic_packet(mac).is_none() {
        return Err(Error::Usage("Supply a valid MAC address.".into()));
    }
    // A sleeping saved Host still has an address. Invitation lookup requires it to be online.
    let address = if target.metadata.raw_address.is_empty() {
        super::resolve_metadata(target.metadata, cancel)?.0
    } else {
        target.metadata.raw_address
    };
    network::wake(&Endpoint::parse(&address)?, mac, cancel)?;
    Ok(())
}
