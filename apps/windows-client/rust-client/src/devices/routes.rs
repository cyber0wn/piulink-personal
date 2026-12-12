use super::{
    check_cancelled, ensure_address_available,
    repository::{Profile, Repository, MISSING},
    resolve_metadata, Endpoint, Invite, TargetMetadata,
};
use crate::{
    commands::Device,
    native_session::{identity::remembered_paired_host, PairedHost},
};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::HashSet,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

mod automatic;
#[cfg(test)]
mod socket_tests;
pub(crate) use automatic::{resolve_explicit_for_stream, resolve_for_stream, StreamRoute};

pub(crate) const WRONG_HOST: &str = "这条连接方式指向另一台电脑，原设备的配对和设置已保留。";
const INVALID: &str = "已保存的连接方式无效。";
const ROUTE_MISSING: &str = "找不到选中的连接方式。";
const CHANGED: &str = "连接方式已经更改，请重新选择。";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RouteKind {
    Direct,
    Invite,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RouteInfo {
    pub id: Uuid,
    pub label: String,
    pub kind: RouteKind,
    pub address: Option<String>,
    pub active: bool,
    pub last_used: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct HistoryEntry {
    pub profile_id: Uuid,
    pub device_name: String,
    pub route: RouteInfo,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct History {
    active: String,
    host_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fixed: Option<bool>,
    routes: Vec<StoredRoute>,
}

impl History {
    #[cfg(test)]
    pub(super) fn route_count(&self) -> usize {
        self.routes.len()
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct StoredRoute {
    id: String,
    label: String,
    last_used: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    confirmed_used: Option<bool>,
    destination: Destination,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Destination {
    Direct {
        address: String,
    },
    Invite {
        link: String,
        #[serde(rename = "cachedAddress", default)]
        cached_address: String,
    },
}

impl Drop for Destination {
    fn drop(&mut self) {
        if let Self::Invite { link, .. } = self {
            link.zeroize();
        }
    }
}

impl Destination {
    fn from_input(input: &str) -> Result<Self, String> {
        let input = input.trim();
        if input.contains("://") {
            Invite::parse(input)?;
            Ok(Self::Invite {
                link: input.to_owned(),
                cached_address: String::new(),
            })
        } else {
            Ok(Self::Direct {
                address: Endpoint::parse(input)?.moonlight_target(),
            })
        }
    }

    fn same_route(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Direct { address: a }, Self::Direct { address: b }) => a.eq_ignore_ascii_case(b),
            (Self::Invite { link: a, .. }, Self::Invite { link: b, .. }) => a == b,
            _ => false,
        }
    }

    fn metadata(&self) -> TargetMetadata {
        match self {
            Self::Direct { address } => TargetMetadata {
                raw_address: address.clone(),
                invite_link: None,
                expected_host: None,
            },
            Self::Invite {
                link,
                cached_address,
            } => TargetMetadata {
                raw_address: cached_address.clone(),
                invite_link: Some(Zeroizing::new(link.clone())),
                expected_host: None,
            },
        }
    }

    fn link(&self) -> Option<&str> {
        match self {
            Self::Invite { link, .. } => Some(link),
            Self::Direct { .. } => None,
        }
    }

    fn invitation_host(&self) -> Result<Option<Uuid>, String> {
        self.link()
            .map(Invite::parse)
            .transpose()
            .map(|invite| invite.map(|invite| invite.host_id))
    }

    fn remembered_host(&self) -> Result<Option<Uuid>, String> {
        match self {
            Self::Direct { address } => remembered_paired_host(&Endpoint::parse_persisted(address)?),
            Self::Invite { .. } => self.invitation_host(),
        }
    }

    fn verify(
        &self,
        expected: Option<Uuid>,
        cancelled: &AtomicBool,
    ) -> Result<(String, Uuid), String> {
        let invite_host = self.invitation_host()?;
        if expected
            .zip(invite_host)
            .is_some_and(|(host, invite)| host != invite)
        {
            return Err(WRONG_HOST.into());
        }
        let (address, _tunnel) = resolve_metadata(self.metadata(), cancelled)?;
        let host = verify_paired_host(&address, expected.or(invite_host), cancelled)?;
        Ok((address, host))
    }
}

impl History {
    pub(super) fn load(profile: &Profile) -> Result<Self, String> {
        let stored = profile.value("connectionRoutes");
        if !stored.is_null() {
            let mut history = Self::deserialize(stored).map_err(|_| INVALID.to_owned())?;
            history.validate()?;
            let primary_id = profile.id().ok_or(INVALID)?.to_string();
            let last_connected = profile.string("lastConnectedAt");
            let native_activity = profile.value("recentApps").is_array();
            for route in &mut history.routes {
                if let Some(used) = route.last_used.as_deref() {
                    if route.confirmed_used.is_none() {
                        // Only the original route could inherit the old WPF launch timestamp.
                        // Native first-frame activity uses the separate typed recentApps field.
                        let matches_last_connection = last_connected == Some(used);
                        let native_first_frame = native_activity && matches_last_connection;
                        let legacy_manual_selection = !native_activity && !matches_last_connection;
                        let confirmed = route.id != primary_id
                            || last_connected.is_none()
                            || native_first_frame
                            || legacy_manual_selection;
                        route.confirmed_used = Some(confirmed);
                    }
                }
            }
            return Ok(history);
        }
        let id = profile.id().ok_or(INVALID)?.to_string();
        let address = profile.string("address").ok_or(INVALID)?.to_owned();
        let destination = match profile
            .string("inviteLink")
            .filter(|link| !link.trim().is_empty())
        {
            Some(link) => Destination::Invite {
                link: link.to_owned(),
                cached_address: address,
            },
            None => Destination::Direct { address },
        };
        Ok(Self {
            active: id.clone(),
            host_id: None,
            fixed: None,
            routes: vec![StoredRoute {
                id,
                label: String::new(),
                last_used: None,
                confirmed_used: None,
                destination,
            }],
        })
    }

    fn validate(&self) -> Result<(), String> {
        let mut ids = HashSet::new();
        if self.host_id.as_deref().is_some_and(|id| guid(id).is_none())
            || self.routes.iter().any(|route| {
                guid(&route.id).is_none()
                    || !ids.insert(route.id.as_str())
                    || validate_label(&route.label).is_err()
                    || route
                        .last_used
                        .as_deref()
                        .is_some_and(|value| date(value).is_none())
                    || match &route.destination {
                        Destination::Direct { address } => Endpoint::parse_persisted(address).is_err(),
                        Destination::Invite {
                            link,
                            cached_address,
                        } => {
                            link.is_empty()
                                || (!cached_address.is_empty()
                                    && Endpoint::parse_persisted(cached_address).is_err())
                        }
                    }
            })
            || !ids.contains(self.active.as_str())
        {
            return Err(INVALID.into());
        }
        Ok(())
    }

    pub(super) fn expected_host(&self) -> Option<Uuid> {
        self.host_id.as_deref().and_then(guid)
    }

    fn is_fixed(&self) -> bool {
        // Before this field was introduced, a validated activation was an explicit
        // choice. Keep that behavior unless the user enables automatic fallback.
        self.fixed.unwrap_or(self.host_id.is_some())
    }

    fn row(&self, id: &str) -> Result<&StoredRoute, String> {
        self.routes
            .iter()
            .find(|route| route.id == id)
            .ok_or(ROUTE_MISSING.into())
    }

    fn row_mut(&mut self, id: &str) -> Result<&mut StoredRoute, String> {
        self.routes
            .iter_mut()
            .find(|route| route.id == id)
            .ok_or(ROUTE_MISSING.into())
    }

    fn public(&self) -> Result<Vec<RouteInfo>, String> {
        let mut rows = self
            .routes
            .iter()
            .map(|route| route.info(&self.active))
            .collect::<Result<Vec<_>, String>>()?;
        rows.sort_by_cached_key(|route| {
            let time = route
                .last_used
                .as_deref()
                .and_then(|value| OffsetDateTime::parse(value, &Rfc3339).ok());
            std::cmp::Reverse((route.active, time))
        });
        Ok(rows)
    }
}

impl StoredRoute {
    fn verified_last_used(&self) -> Option<OffsetDateTime> {
        if self.confirmed_used != Some(true) {
            return None;
        }
        OffsetDateTime::parse(self.last_used.as_deref()?, &Rfc3339).ok()
    }

    fn info(&self, active: &str) -> Result<RouteInfo, String> {
        let (kind, address, default) = match &self.destination {
            Destination::Direct { address } => (
                RouteKind::Direct,
                Some(Endpoint::parse_persisted(address)?.moonlight_target()),
                "直接连接",
            ),
            Destination::Invite { .. } => (RouteKind::Invite, None, "PiuLink 邀请"),
        };
        let label = if self.label.is_empty() {
            default
        } else {
            &self.label
        };
        Ok(RouteInfo {
            id: guid(&self.id).ok_or(INVALID)?,
            label: label.to_owned(),
            kind,
            address,
            active: self.id == active,
            last_used: self.verified_last_used().and(self.last_used.clone()),
        })
    }
}

pub(crate) fn connection_history(profile: Option<Uuid>) -> Result<Vec<HistoryEntry>, String> {
    history_entries(&Repository::local()?.load()?, profile)
}

fn history_entries(
    profiles: &[Profile],
    filter: Option<Uuid>,
) -> Result<Vec<HistoryEntry>, String> {
    let mut entries = Vec::new();
    for profile in profiles {
        let profile_id = profile.id().ok_or(INVALID)?;
        if filter.is_some_and(|id| id != profile_id) {
            continue;
        }
        let history = History::load(profile)?;
        let Some(host_id) = history.expected_host() else {
            continue;
        };
        let device_name = profile.string("name").ok_or(INVALID)?;
        for stored in &history.routes {
            let Some(used) = stored.verified_last_used() else {
                continue;
            };
            if matches!(stored.destination, Destination::Invite { .. })
                && stored.destination.invitation_host().ok().flatten() != Some(host_id)
            {
                continue;
            }
            entries.push((
                device_name.to_lowercase(),
                Reverse(used),
                HistoryEntry {
                    profile_id,
                    device_name: device_name.to_owned(),
                    route: stored.info(&history.active)?,
                },
            ));
        }
    }
    entries.sort_by(|(name_a, time_a, a), (name_b, time_b, b)| {
        (name_a, a.profile_id, time_a, a.route.id).cmp(&(name_b, b.profile_id, time_b, b.route.id))
    });
    Ok(entries.into_iter().map(|(_, _, entry)| entry).collect())
}

pub(crate) fn list(profile_id: &str) -> Result<(Vec<RouteInfo>, bool), String> {
    let id = parse_profile(profile_id)?;
    let profiles = Repository::local()?.load()?;
    let profile = profiles
        .iter()
        .find(|profile| profile.id() == Some(id))
        .ok_or(MISSING)?;
    let history = History::load(profile)?;
    Ok((history.public()?, history.is_fixed()))
}

pub(crate) fn set_fixed(
    profile_id: &str,
    fixed: bool,
    cancelled: &AtomicBool,
) -> Result<(), String> {
    change(profile_id, cancelled, |history| {
        history.fixed = Some(fixed);
        Ok(())
    })
    .map(|_| ())
}

pub(crate) fn add(
    profile_id: &str,
    input: &str,
    label: &str,
    cancelled: &AtomicBool,
) -> Result<Vec<RouteInfo>, String> {
    let destination = Destination::from_input(input)?;
    let label = validate_label(label)?;
    change(profile_id, cancelled, |history| {
        if history
            .routes
            .iter()
            .any(|route| route.destination.same_route(&destination))
        {
            return Err("已保存这条连接方式。".into());
        }
        if let (Some(host), Some(link)) = (history.expected_host(), destination.link()) {
            if Invite::parse(link)?.host_id != host {
                return Err(WRONG_HOST.into());
            }
        }
        history.routes.push(StoredRoute {
            id: Uuid::new_v4().to_string(),
            label: label.to_owned(),
            last_used: None,
            confirmed_used: None,
            destination,
        });
        Ok(())
    })
}

pub(crate) fn rename(
    profile_id: &str,
    route_id: Uuid,
    label: &str,
    cancelled: &AtomicBool,
) -> Result<Vec<RouteInfo>, String> {
    let label = validate_label(label)?;
    change(profile_id, cancelled, |history| {
        history.row_mut(&route_id.to_string())?.label = label.to_owned();
        Ok(())
    })
}

pub(crate) fn remove(
    profile_id: &str,
    route_id: Uuid,
    cancelled: &AtomicBool,
) -> Result<Vec<RouteInfo>, String> {
    let id = route_id.to_string();
    change(profile_id, cancelled, |history| {
        if history.active == id {
            return Err("请先启用另一条连接方式，再移除当前连接。".into());
        }
        let index = history
            .routes
            .iter()
            .position(|route| route.id == id)
            .ok_or(ROUTE_MISSING)?;
        history.routes.remove(index);
        Ok(())
    })
}

pub(crate) fn activate(
    profile_id: &str,
    route_id: Uuid,
    cancelled: &AtomicBool,
) -> Result<Device, String> {
    activate_with(
        &Repository::local()?,
        parse_profile(profile_id)?,
        route_id,
        cancelled,
        Destination::remembered_host,
        Destination::verify,
    )
}

fn activate_with(
    repository: &Repository,
    profile_id: Uuid,
    route_id: Uuid,
    cancelled: &AtomicBool,
    remembered: impl Fn(&Destination) -> Result<Option<Uuid>, String>,
    verify: impl Fn(&Destination, Option<Uuid>, &AtomicBool) -> Result<(String, Uuid), String>,
) -> Result<Device, String> {
    check_cancelled(cancelled)?;
    let profiles = repository.load()?;
    let profile = profiles
        .iter()
        .find(|profile| profile.id() == Some(profile_id))
        .ok_or(MISSING)?;
    let history = History::load(profile)?;
    let id = route_id.to_string();
    let selected = &history.row(&id)?.destination;
    let prior = &history.row(&history.active)?.destination;
    let expected = match (history.expected_host(), history.active == id) {
        (Some(host), _) => Some(host),
        (None, true) => None,
        (None, false) => match remembered(prior)? {
            Some(host) => Some(host),
            None => Some(verify(prior, None, cancelled)?.1),
        },
    };
    check_cancelled(cancelled)?;
    let (address, discovered) = verify(selected, expected, cancelled)?;
    if expected.is_some_and(|host| host != discovered) {
        return Err(WRONG_HOST.into());
    }
    let when = OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .map_err(|_| INVALID)?;
    repository.mutate(cancelled, |profiles| {
        ensure_address_available(profiles, &address, Some(profile_id))?;
        let profile = profiles
            .iter_mut()
            .find(|profile| profile.id() == Some(profile_id))
            .ok_or(MISSING)?;
        let mut current = History::load(profile)?;
        if current.active != history.active
            || current.row(&history.active)?.destination != *prior
            || current.row(&id)?.destination != *selected
            || current
                .expected_host()
                .is_some_and(|host| host != discovered)
        {
            return Err(CHANGED.into());
        }
        let row = current.row_mut(&id)?;
        row.last_used = Some(when);
        row.confirmed_used = Some(true);
        if let Destination::Invite { cached_address, .. } = &mut row.destination {
            cached_address.clone_from(&address);
        }
        profile.select_route(&address, row.destination.link());
        current.active = id;
        current.host_id = Some(discovered.to_string());
        current.fixed = Some(true);
        profile.save_history(&current)?;
        profile.device()
    })
}

fn change(
    profile_id: &str,
    cancelled: &AtomicBool,
    transaction: impl FnOnce(&mut History) -> Result<(), String>,
) -> Result<Vec<RouteInfo>, String> {
    let id = parse_profile(profile_id)?;
    Repository::local()?.mutate(cancelled, |profiles| {
        let profile = profiles
            .iter_mut()
            .find(|profile| profile.id() == Some(id))
            .ok_or(MISSING)?;
        let mut history = History::load(profile)?;
        transaction(&mut history)?;
        profile.save_history(&history)?;
        history.public()
    })
}

pub(super) fn record_address_edit(profile: &mut Profile, address: &str) -> Result<(), String> {
    let mut history = History::load(profile)?;
    let destination = Destination::Direct {
        address: address.to_owned(),
    };
    history.active = match history
        .routes
        .iter()
        .find(|row| row.destination.same_route(&destination))
    {
        Some(existing) => existing.id.clone(),
        None => {
            let id = Uuid::new_v4().to_string();
            history.routes.push(StoredRoute {
                id: id.clone(),
                label: String::new(),
                last_used: None,
                confirmed_used: None,
                destination,
            });
            id
        }
    };
    profile.save_history(&history)
}

pub(super) fn record_used(
    profile: &mut Profile,
    route_id: Uuid,
    host_id: Uuid,
    stamp: &str,
) -> Result<(), String> {
    if host_id.is_nil() {
        return Err(WRONG_HOST.into());
    }
    let used = OffsetDateTime::parse(stamp, &Rfc3339).map_err(|_| INVALID)?;
    let mut history = History::load(profile)?;
    let route_id = route_id.to_string();
    match history.expected_host() {
        Some(expected) if expected != host_id => return Err(WRONG_HOST.into()),
        None if history.active != route_id
            && history
                .row(&history.active)?
                .destination
                .remembered_host()?
                != Some(host_id) =>
        {
            return Err(CHANGED.into());
        }
        _ => {}
    }
    let route = history.row_mut(&route_id)?;
    if route
        .destination
        .invitation_host()?
        .is_some_and(|expected| host_id != expected)
    {
        return Err(WRONG_HOST.into());
    }
    if route.verified_last_used().is_none_or(|prior| used > prior) {
        route.last_used = Some(stamp.to_owned());
    }
    route.confirmed_used = Some(true);
    history.fixed = Some(history.is_fixed());
    history.host_id = Some(host_id.to_string());
    profile.save_history(&history)
}

pub(crate) fn clear_host_authorization(
    profile_id: Uuid,
    cancelled: &AtomicBool,
) -> Result<(), String> {
    let mut cleared: Option<(Option<Uuid>, Option<String>)> = None;
    Repository::local()?.mutate(cancelled, |profiles| {
        let profile = profiles
            .iter_mut()
            .find(|profile| profile.id() == Some(profile_id))
            .ok_or(MISSING)?;
        let mut history = History::load(profile)?;
        let expected_host = history.expected_host();
        let active_addr = history
            .row(&history.active)
            .ok()
            .and_then(|row| match &row.destination {
                Destination::Direct { address } => Some(address.clone()),
                Destination::Invite { cached_address, .. } if !cached_address.is_empty() => {
                    Some(cached_address.clone())
                }
                Destination::Invite { .. } => None,
            });
        history.host_id = None;
        profile.save_history(&history)?;
        cleared = Some((expected_host, active_addr));
        Ok(())
    })?;
    if let Some((host_id, address)) = cleared {
        crate::stream::access::forget_host(host_id, address.as_deref())?;
    }
    Ok(())
}

pub(super) fn profile_host_id(profile: &Profile) -> Option<Uuid> {
    if let Ok(history) = History::load(profile) {
        if let Some(id) = history.expected_host() {
            return Some(id);
        }
        if let Some(id) = history
            .routes
            .iter()
            .find_map(|route| route.destination.remembered_host().ok().flatten())
        {
            return Some(id);
        }
    }
    profile
        .target_metadata()
        .ok()
        .and_then(|meta| meta.expected_host)
}

pub(super) fn merge_route(
    profile: &mut Profile,
    address: &str,
    link: Option<&str>,
    host_id: Uuid,
) -> Result<(), String> {
    let mut history = History::load(profile)?;
    let destination = match link {
        Some(link) => Destination::Invite {
            link: link.to_owned(),
            cached_address: address.to_owned(),
        },
        None => Destination::Direct {
            address: address.to_owned(),
        },
    };
    let label = match &destination {
        Destination::Invite { .. } => "邀请链接".to_owned(),
        Destination::Direct { address } => address.clone(),
    };
    if let Some(existing) = history
        .routes
        .iter_mut()
        .find(|route| route.destination.same_route(&destination))
    {
        if let Destination::Invite { cached_address, .. } = &mut existing.destination {
            cached_address.clone_from(&address.to_owned());
        }
    } else {
        history.routes.push(StoredRoute {
            id: Uuid::new_v4().to_string(),
            label,
            last_used: None,
            confirmed_used: None,
            destination,
        });
    }
    if history.expected_host().is_none() {
        history.host_id = Some(host_id.to_string());
    }
    profile.save_history(&history)
}

pub(super) fn verify_paired_host(
    address: &str,
    expected: Option<Uuid>,
    cancelled: &AtomicBool,
) -> Result<Uuid, String> {
    check_cancelled(cancelled)?;
    let host =
        PairedHost::discover_expected_cancellable(address, expected, Some(cancelled), WRONG_HOST)?;
    confirm_paired_host(&host, expected, cancelled)
}

fn confirm_paired_host(
    host: &PairedHost,
    expected: Option<Uuid>,
    cancelled: &AtomicBool,
) -> Result<Uuid, String> {
    let id = host.host_id().parse::<Uuid>().map_err(|_| WRONG_HOST)?;
    if expected.is_some_and(|expected| expected != id) {
        return Err(WRONG_HOST.into());
    }
    let response = host.game_request_cancellable(
        "serverinfo",
        Instant::now() + Duration::from_secs(8),
        Some(cancelled),
    )?;
    check_cancelled(cancelled)?;
    let xml = std::str::from_utf8(&response.body).map_err(|_| WRONG_HOST)?;
    let xml = roxmltree::Document::parse(xml).map_err(|_| WRONG_HOST)?;
    let root = xml.root_element();
    let field = |name| {
        root.children()
            .find(|node| node.has_tag_name(name))
            .and_then(|node| node.text())
    };
    if response.status != 200
        || root.attribute("status_code") != Some("200")
        || field("PairStatus") != Some("1")
        || field("uniqueid").and_then(|value| value.parse().ok()) != Some(id)
    {
        return Err(WRONG_HOST.into());
    }
    Ok(id)
}

fn parse_profile(id: &str) -> Result<Uuid, String> {
    id.parse().map_err(|_| MISSING.into())
}

fn guid(value: &str) -> Option<Uuid> {
    let id = value.parse::<Uuid>().ok()?;
    (!id.is_nil() && id.to_string() == value).then_some(id)
}

fn date(value: &str) -> Option<&str> {
    OffsetDateTime::parse(value, &Rfc3339).ok().map(|_| value)
}

fn validate_label(label: &str) -> Result<&str, String> {
    let label = label.trim();
    if label.encode_utf16().count() > 64
        || label.contains("://")
        || label.chars().any(|ch| {
            ch.is_control() || matches!(ch, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        })
    {
        return Err("请输入 64 个字符以内的连接名称。".into());
    }
    Ok(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::{
        cell::Cell,
        fs,
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        path::PathBuf,
        thread,
    };

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("piulink-route-test-{}", Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn repository(&self) -> Repository {
            Repository::for_test(self.0.join("hosts.json"))
        }

        fn seed(&self) -> (Uuid, Uuid) {
            let profile_id = Uuid::new_v4();
            let route_id = Uuid::new_v4();
            let profile = json!({
                "id": profile_id.to_string(),
                "name": "机房",
                "address": "original.local",
                "macAddress": "00:11:22:33:44:55",
                "accessHostKey": "original-key-retained",
                "streamSettings": {"framesPerSecond":90}
            });
            let mut profile = Profile::deserialize(profile).unwrap();
            let mut history = History::load(&profile).unwrap();
            history.routes.push(StoredRoute {
                id: route_id.to_string(),
                label: "异地".into(),
                last_used: None,
                confirmed_used: None,
                destination: Destination::from_input("desk.ts.net:48200").unwrap(),
            });
            profile.save_history(&history).unwrap();
            fs::write(
                self.0.join("hosts.json"),
                serde_json::to_vec(&vec![profile]).unwrap(),
            )
            .unwrap();
            (profile_id, route_id)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn first_verified_session_binds_host_and_records_only_the_selected_route() {
        let host = Uuid::from_u128(42);
        let mut profile = Profile::new("Desk", "old.local", None, None).unwrap();
        let original = profile.id().unwrap();
        record_address_edit(&mut profile, "new.local").unwrap();
        profile.select_route("new.local", None);
        let history = History::load(&profile).unwrap();
        let current = guid(&history.active).unwrap();
        assert_ne!(current, original);
        let stamp = "2026-11-10T16:00:00Z";
        assert!(record_used(&mut profile, original, host, stamp).is_err());

        record_used(&mut profile, current, host, stamp).unwrap();
        let history = History::load(&profile).unwrap();
        assert_eq!(history.expected_host(), Some(host));
        assert_eq!(history.fixed, Some(false));
        assert_eq!(
            history
                .row(&current.to_string())
                .unwrap()
                .last_used
                .as_deref(),
            Some(stamp)
        );
        assert!(history
            .row(&original.to_string())
            .unwrap()
            .last_used
            .is_none());

        assert!(record_used(&mut profile, current, Uuid::from_u128(43), stamp).is_err());
        assert!(record_used(&mut profile, Uuid::from_u128(99), host, stamp).is_err());
        record_used(&mut profile, original, host, stamp).unwrap();
        let history = History::load(&profile).unwrap();
        assert_eq!(history.active, current.to_string());
        assert_eq!(profile.string("address"), Some("new.local"));
        assert_eq!(
            history
                .row(&original.to_string())
                .unwrap()
                .last_used
                .as_deref(),
            Some(stamp)
        );
    }

    #[test]
    fn legacy_invite_gets_repeatable_id_and_safe_route_projection() {
        let room = "a".repeat(64);
        let token = "B".repeat(64);
        let key = "C".repeat(64);
        let host_id = Uuid::new_v4();
        let link = format!("https://router.test/piulink/join#{room}.{host_id}.{key}.{token}.");
        let profile = Profile::new("Legacy", "127.0.0.4", Some(&link), None).unwrap();
        let snapshot = History::load(&profile).unwrap().public().unwrap();
        let stored = &snapshot[0];
        assert_eq!(stored.id, profile.id().unwrap());
        assert_eq!(stored.kind, RouteKind::Invite);
        assert!(stored.active && stored.address.is_none());
        let formatted = format!("{snapshot:?}");
        assert!(!formatted.contains(&token));
        assert!(!formatted.contains(&link));
        assert!(validate_label(&link).is_err());
    }

    #[test]
    fn history_filters_by_verified_use_and_sorts_each_device_by_actual_time() {
        let alpha = Uuid::from_u128(10);
        let zoom = Uuid::from_u128(20);
        let never = Uuid::from_u128(31);
        let host = Uuid::from_u128(40);
        let other = Uuid::from_u128(41);
        let invite_route = Uuid::from_u128(11);
        let direct_route = Uuid::from_u128(12);
        let room = "a".repeat(64);
        let secret = "B".repeat(64);
        let key = "C".repeat(64);
        let invite = format!("https://router.test/piulink/join#{room}.{host}.{key}.{secret}.");
        let wrong = format!("https://router.test/piulink/join#{room}.{other}");
        let alpha_profile = Profile::deserialize(json!({
            "id": alpha.to_string(),
            "name": "alpha",
            "address": "primary.local",
            "lastConnectedAt": "2026-11-01T23:00:00Z",
            "connectionRoutes": {
                "active": alpha.to_string(),
                "hostId": host.to_string(),
                "fixed": true,
                "routes": [
                    {
                        "id": alpha.to_string(),
                        "label": "Old launch",
                        "lastUsed": "2026-11-01T23:00:00Z",
                        "destination": {"kind": "direct", "address": "primary.local"}
                    },
                    {
                        "id": invite_route.to_string(),
                        "label": "Remote",
                        "lastUsed": "2026-11-01T17:00:00-08:00",
                        "confirmedUsed": true,
                        "destination": {"kind": "invite", "link": invite}
                    },
                    {
                        "id": direct_route.to_string(),
                        "label": "",
                        "lastUsed": "2026-11-02T08:30:00+08:00",
                        "destination": {"kind": "direct", "address": "secondary.local"}
                    },
                    {
                        "id": Uuid::from_u128(13).to_string(),
                        "label": "Unverified",
                        "lastUsed": "2026-11-03T08:30:00+08:00",
                        "confirmedUsed": false,
                        "destination": {"kind": "direct", "address": "unverified.local"}
                    },
                    {
                        "id": Uuid::from_u128(14).to_string(),
                        "label": "Wrong host",
                        "lastUsed": "2026-11-04T08:30:00+08:00",
                        "confirmedUsed": true,
                        "destination": {"kind": "invite", "link": wrong}
                    },
                    {
                        "id": Uuid::from_u128(15).to_string(),
                        "label": "Never used",
                        "destination": {"kind": "direct", "address": "never-used.local"}
                    }
                ]
            }
        }))
        .unwrap();
        let zoom_profile = Profile::deserialize(json!({
            "id": zoom.to_string(),
            "name": "Zoom",
            "address": "test.local",
            "lastConnectedAt": "2026-12-01T00:00:00Z",
            "recentApps": [{"id": 1, "name": "Desktop"}],
            "connectionRoutes": {
                "active": zoom.to_string(),
                "hostId": host.to_string(),
                "routes": [{
                    "id": zoom.to_string(),
                    "label": "",
                    "lastUsed": "2026-12-01T00:00:00Z",
                    "destination": {"kind": "direct", "address": "test.local"}
                }]
            }
        }))
        .unwrap();
        let legacy_only = Profile::deserialize(json!({
            "id": never.to_string(),
            "name": "No paired history",
            "address": "local.test",
            "lastConnectedAt": "2026-12-01T00:00:00Z"
        }))
        .unwrap();
        assert!(History::load(&legacy_only).unwrap().routes[0]
            .last_used
            .is_none());
        let profiles = [zoom_profile, legacy_only, alpha_profile];
        let all = history_entries(&profiles, None).unwrap();
        let rows = all
            .iter()
            .map(|entry| (entry.profile_id, entry.route.id))
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            [(alpha, invite_route), (alpha, direct_route), (zoom, zoom)]
        );
        assert_eq!(all[0].device_name, "alpha");
        assert_eq!(all[0].route.kind, RouteKind::Invite);
        assert!(all[0].route.address.is_none());
        let projection = format!("{all:?}");
        assert!(!projection.contains(&room));
        assert!(!projection.contains(&secret));
        assert!(!projection.contains("router.test"));
        assert_eq!(history_entries(&profiles, Some(alpha)).unwrap(), all[..2]);
        assert!(history_entries(&profiles, Some(never)).unwrap().is_empty());
    }

    #[test]
    fn first_switch_proves_both_same_host_and_preserves_existing_settings() {
        let fixture = Fixture::new();
        let (profile_id, route_id) = fixture.seed();
        let repository = fixture.repository();
        let cancel = AtomicBool::new(false);
        let owner = Uuid::new_v4();
        let result = activate_with(
            &repository,
            profile_id,
            route_id,
            &cancel,
            |_| Ok(None),
            |destination, expected, _| {
                let address = destination.metadata().raw_address;
                if address == "original.local" {
                    assert_eq!(expected, None);
                    return Ok((address, owner));
                }
                assert_eq!(expected, Some(owner));
                Ok((address, Uuid::new_v4()))
            },
        );
        assert_eq!(result.unwrap_err(), WRONG_HOST);
        assert_eq!(
            repository.load().unwrap()[0].device().unwrap().address,
            "original.local"
        );

        let switched = activate_with(
            &repository,
            profile_id,
            route_id,
            &cancel,
            |_| Ok(None),
            |destination, expected, _| {
                let address = destination.metadata().raw_address;
                assert_eq!(expected, (address != "original.local").then_some(owner));
                Ok((address, owner))
            },
        )
        .unwrap();
        assert_eq!(switched.id, Some(profile_id.to_string()));
        assert_eq!(switched.address, "desk.ts.net:48200");
        let snapshot = repository.load().unwrap();
        let saved = &snapshot[0];
        assert_eq!(saved.target_metadata().unwrap().expected_host, Some(owner));
        assert_eq!(saved.string("macAddress"), Some("00:11:22:33:44:55"));
        assert_eq!(saved.string("accessHostKey"), Some("original-key-retained"));
        assert_eq!(
            saved
                .device()
                .unwrap()
                .stream_settings
                .unwrap()
                .frames_per_second,
            90
        );
        let history = History::load(saved).unwrap().public().unwrap();
        assert_eq!(history[0].id, route_id);
        assert!(history[0].last_used.is_some());

        let validated = Cell::new(0);
        activate_with(
            &repository,
            profile_id,
            profile_id,
            &cancel,
            |_| panic!("A bound route never needs to inspect the original address"),
            |destination, expected, _| {
                assert_eq!(expected, Some(owner));
                assert_eq!(destination.metadata().raw_address, "original.local");
                validated.set(validated.get() + 1);
                Ok(("original.local".into(), owner))
            },
        )
        .unwrap();
        assert_eq!(validated.get(), 1);
    }

    #[test]
    fn concurrent_route_replacement_cannot_reuse_the_old_proof() {
        let fixture = Fixture::new();
        let (profile_id, route_id) = fixture.seed();
        let repository = fixture.repository();
        let cancel = AtomicBool::new(false);
        let owner = Uuid::new_v4();
        let result = activate_with(
            &repository,
            profile_id,
            route_id,
            &cancel,
            |_| Ok(None),
            |destination, expected, _| {
                if expected.is_some() {
                    repository.mutate(&cancel, |profiles| {
                        let profile = &mut profiles[0];
                        let mut history = History::load(profile)?;
                        history.row_mut(&route_id.to_string())?.destination =
                            Destination::from_input("new.local")?;
                        profile.save_history(&history)
                    })?;
                }
                Ok((destination.metadata().raw_address, owner))
            },
        );
        assert_eq!(result.unwrap_err(), CHANGED);
        let records: Value =
            serde_json::from_slice(&fs::read(fixture.0.join("hosts.json")).unwrap()).unwrap();
        assert_eq!(records[0]["address"], "original.local");
        assert_eq!(
            records[0]["connectionRoutes"]["routes"][1]["destination"]["address"],
            "new.local"
        );
    }

    #[test]
    fn a_remembered_pin_allows_switching_with_the_original_endpoint_offline() {
        let fixture = Fixture::new();
        let (profile_id, route_id) = fixture.seed();
        let repository = fixture.repository();
        let owner = Uuid::new_v4();
        let device = activate_with(
            &repository,
            profile_id,
            route_id,
            &AtomicBool::new(false),
            |prior| {
                assert_eq!(prior.metadata().raw_address, "original.local");
                Ok(Some(owner))
            },
            |candidate, expected, _| {
                assert_eq!(expected, Some(owner));
                let address = candidate.metadata().raw_address;
                assert_eq!(address, "desk.ts.net:48200");
                Ok((address, owner))
            },
        )
        .unwrap();
        assert_eq!(device.address, "desk.ts.net:48200");
    }

    #[test]
    fn the_pinned_tls_response_must_confirm_the_expected_paired_host() {
        let owner = Uuid::new_v4();
        let other = Uuid::new_v4();
        for (reported, paired) in [(owner, "1"), (other, "1"), (owner, "0")] {
            let socket = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let peer = socket.local_addr().unwrap();
            let (host, config) = crate::native_session::paired_fixture(peer, &owner.to_string());
            let server = thread::spawn(move || {
                let (socket, _) = socket.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(6)))
                    .unwrap();
                let tls = rustls::StreamOwned::new(
                    rustls::ServerConnection::new(config).unwrap(),
                    socket,
                );
                let mut tls = BufReader::new(tls);
                let mut line = String::new();
                assert_ne!(tls.read_line(&mut line).unwrap(), 0);
                assert!(line.starts_with("GET /serverinfo?uniqueid="));
                loop {
                    line.clear();
                    assert_ne!(tls.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                }
                let xml = format!("<root status_code=\"200\"><uniqueid>{reported}</uniqueid><PairStatus>{paired}</PairStatus></root>");
                write!(
                    tls.get_mut(),
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{xml}",
                    xml.len()
                )
                .unwrap();
                tls.get_mut().flush().unwrap();
            });
            let cancel = AtomicBool::new(false);
            let confirmed = confirm_paired_host(&host, Some(owner), &cancel);
            if reported == owner && paired == "1" {
                assert_eq!(confirmed.unwrap(), owner);
            } else {
                assert_eq!(confirmed.unwrap_err(), WRONG_HOST);
            }
            server.join().unwrap();
        }
    }
}
