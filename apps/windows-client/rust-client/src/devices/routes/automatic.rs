use super::{
    check_cancelled, confirm_paired_host, guid, remembered_paired_host, resolve_metadata,
    Destination, Endpoint, History, PairedHost, Repository, TargetMetadata, CHANGED, INVALID,
    MISSING, WRONG_HOST,
};
use crate::{
    devices::{network::on_link_ipv4, repository},
    invite::Route,
    native_session::identity::paired_host_fingerprint,
};
use std::{
    cmp::Reverse,
    collections::{HashSet, VecDeque},
    net::IpAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const PROBE_INTERVAL: Duration = Duration::from_millis(25);
const PRIMARY_GRACE: Duration = Duration::from_millis(750);
const LAN_GRACE: Duration = Duration::from_millis(750);
const DIRECT_WORKERS: usize = 3;
const SEARCH_LIMIT: Duration = Duration::from_secs(40);
const NO_ROUTE: &str = "没有找到可用的已配对线路。请在连接线路中选择或检查地址。";
const NO_WORKER: &str = "无法启动线路检测，请重试。";
const NO_ORIGINAL_PAIR: &str = "此设备缺少可用的原配对证书，请先通过当前线路完成配对。";

pub(crate) struct StreamRoute {
    pub address: String,
    pub tunnel: Option<Route>,
    pub expected_host: Option<Uuid>,
    pub paired_peer: Option<PairedHost>,
    pub route_id: Option<Uuid>,
}

struct Candidate {
    id: Uuid,
    metadata: TargetMetadata,
}

struct Alternatives {
    direct: Vec<Candidate>,
    invitation: Option<Candidate>,
    invite_delay: Duration,
}

impl Alternatives {
    fn empty() -> Self {
        Self {
            direct: Vec::new(),
            invitation: None,
            invite_delay: Duration::ZERO,
        }
    }

    fn is_empty(&self) -> bool {
        self.direct.is_empty() && self.invitation.is_none()
    }
}

pub(crate) fn resolve_for_stream(
    target: &str,
    cancelled: &AtomicBool,
) -> Result<StreamRoute, String> {
    check_cancelled(cancelled)?;
    if target.trim().contains("://") {
        return resolve_current(crate::devices::target_metadata(target)?, None, cancelled);
    }
    let repository = Repository::local()?;
    let profiles = repository.load()?;
    let Some(profile) = repository::find(&profiles, target)? else {
        return resolve_current(crate::devices::target_metadata(target)?, None, cancelled);
    };
    let history = History::load(profile)?;
    let active = history.row(&history.active)?;
    let id = guid(&active.id).ok_or(INVALID)?;
    let metadata = profile.target_metadata()?;
    let known_host = original_host(&history, &metadata)?;

    let paired = match known_host {
        Some(id) => original_pin(id).ok().map(|pin| (id, pin)),
        None => None,
    };
    let Some((host_id, fingerprint)) = paired else {
        // A first connection (or a profile whose local pairing record is missing)
        // can still use the existing authorization workflow on the selected
        // destination. It cannot authorize an alternate route.
        return resolve_current(metadata, Some(id), cancelled);
    };

    let primary = Candidate { id, metadata };
    let alternatives = plan(&history, host_id);
    select_paired_stream(
        &repository,
        profile,
        &history,
        primary,
        alternatives,
        (host_id, fingerprint),
        cancelled,
    )
}

pub(crate) fn resolve_explicit_for_stream(
    target: &str,
    route_id: Uuid,
    cancelled: &AtomicBool,
) -> Result<StreamRoute, String> {
    check_cancelled(cancelled)?;
    let repository = Repository::local()?;
    let profiles = repository.load()?;
    let profile = repository::find(&profiles, target)?.ok_or(MISSING)?;
    let history = History::load(profile)?;
    let (candidate, original) = prepare_explicit(
        &history,
        &profile.target_metadata()?,
        route_id,
        original_pin,
    )?;
    select_paired_stream(
        &repository,
        profile,
        &history,
        candidate,
        Alternatives::empty(),
        original,
        cancelled,
    )
}

type PairedIdentity = (Uuid, [u8; 32]);

fn prepare_explicit(
    history: &History,
    active: &TargetMetadata,
    route_id: Uuid,
    read_pin: impl FnOnce(Uuid) -> Result<[u8; 32], String>,
) -> Result<(Candidate, PairedIdentity), String> {
    let selected = history.row(&route_id.to_string())?;
    let host_id = original_host(history, active)?.ok_or(NO_ORIGINAL_PAIR)?;
    if selected
        .destination
        .invitation_host()?
        .is_some_and(|claimed| claimed != host_id)
    {
        return Err(WRONG_HOST.into());
    }
    let pin = read_pin(host_id).map_err(|_| NO_ORIGINAL_PAIR)?;
    Ok((
        Candidate {
            id: route_id,
            metadata: selected.destination.metadata(),
        },
        (host_id, pin),
    ))
}

fn original_host(history: &History, active: &TargetMetadata) -> Result<Option<Uuid>, String> {
    if let Some(host) = history.expected_host() {
        return Ok(Some(host));
    }
    match &active.invite_link {
        Some(link) => Ok(Some(crate::devices::Invite::parse(link)?.host_id)),
        None => remembered_paired_host(&Endpoint::parse_persisted(&active.raw_address)?),
    }
}

fn original_pin(host: Uuid) -> Result<[u8; 32], String> {
    paired_host_fingerprint(&host.to_string())
}

fn select_paired_stream(
    repository: &Repository,
    profile: &repository::Profile,
    history: &History,
    primary: Candidate,
    alternatives: Alternatives,
    original: PairedIdentity,
    cancelled: &AtomicBool,
) -> Result<StreamRoute, String> {
    let (host_id, fingerprint) = original;
    let selected = first_verified(
        primary,
        alternatives,
        PRIMARY_GRACE,
        SEARCH_LIMIT,
        cancelled,
        move |candidate, stop| verify(candidate, host_id, fingerprint, stop),
    )?;
    check_cancelled(cancelled)?;
    let current_profiles = repository.load()?;
    let current = current_profiles
        .iter()
        .find(|candidate| candidate.id() == profile.id())
        .ok_or(MISSING)?;
    validate_selection(
        history,
        &History::load(current)?,
        selected.route_id.ok_or(INVALID)?,
        host_id,
    )?;
    if original_pin(host_id)? != fingerprint {
        return Err(WRONG_HOST.into());
    }
    check_cancelled(cancelled)?;
    Ok(selected)
}

fn validate_selection(
    previous: &History,
    current: &History,
    selected: Uuid,
    host: Uuid,
) -> Result<(), String> {
    let same_route = |id| {
        previous
            .row(id)
            .ok()
            .zip(current.row(id).ok())
            .is_some_and(|(old, new)| old.destination.same_route(&new.destination))
    };
    if previous.active != current.active
        || previous.is_fixed() != current.is_fixed()
        || current.expected_host().is_some_and(|owner| host != owner)
        || !same_route(&previous.active)
        || !same_route(&selected.to_string())
    {
        return Err(CHANGED.into());
    }
    Ok(())
}

fn resolve_current(
    mut metadata: TargetMetadata,
    route_id: Option<Uuid>,
    cancelled: &AtomicBool,
) -> Result<StreamRoute, String> {
    // Pairing may need to be restored. Keep the saved identity for the stream's
    // advertisement check, while allowing authorization to acquire a new pin.
    let expected_host = original_host_for_unpaired_route(&metadata)?;
    metadata.expected_host = None;
    let (address, tunnel) = resolve_metadata(metadata, cancelled)?;
    check_cancelled(cancelled)?;
    Ok(StreamRoute {
        address,
        tunnel,
        expected_host,
        paired_peer: None,
        route_id,
    })
}

fn original_host_for_unpaired_route(metadata: &TargetMetadata) -> Result<Option<Uuid>, String> {
    let invited = metadata.invite_link.as_deref().map(|link| crate::devices::Invite::parse(link).map(|invite| invite.host_id)).transpose()?;
    if matches!((metadata.expected_host, invited), (Some(saved), Some(invite)) if saved != invite) {
        return Err(WRONG_HOST.into());
    }
    Ok(metadata.expected_host.or(invited))
}

fn plan(history: &History, host_id: Uuid) -> Alternatives {
    plan_with(history, host_id, on_link_ipv4)
}

fn plan_with(
    history: &History,
    host_id: Uuid,
    on_link: impl Fn(&Endpoint) -> bool,
) -> Alternatives {
    if history.is_fixed() {
        return Alternatives::empty();
    }
    let latest = |route: &super::StoredRoute| route.verified_last_used();
    let mut addresses = HashSet::new();
    if let Ok(active) = history.row(&history.active) {
        if let Destination::Direct { address } = &active.destination {
            addresses.insert(address.to_ascii_lowercase());
        }
    }
    let mut direct = Vec::new();
    let mut invitation = None;
    let newest_used = history.routes.iter().filter_map(latest).max();
    for row in &history.routes {
        let Some(id) = guid(&row.id).filter(|_| row.id != history.active) else {
            continue;
        };
        let used = latest(row);
        match &row.destination {
            Destination::Direct { address } => {
                let Ok(endpoint) = Endpoint::parse(address) else {
                    continue;
                };
                if endpoint
                    .host
                    .trim_end_matches('.')
                    .eq_ignore_ascii_case("localhost")
                    || endpoint.host.parse::<IpAddr>().is_ok_and(|ip| {
                        let ip = ip.to_canonical();
                        ip.is_loopback() || ip.is_unspecified() || ip.is_multicast()
                    })
                    || !addresses.insert(endpoint.moonlight_target().to_ascii_lowercase())
                {
                    continue;
                }
                direct.push((
                    on_link(&endpoint),
                    used,
                    Candidate {
                        id,
                        metadata: row.destination.metadata(),
                    },
                ));
            }
            Destination::Invite { .. } => {
                // Only a previously accepted invitation for the original paired
                // UUID is eligible. Adding a link does not make it eligible.
                let Some(used) = used else { continue };
                if row.destination.invitation_host().ok().flatten() == Some(host_id)
                    && invitation.as_ref().is_none_or(|(prior, _)| used > *prior)
                {
                    invitation = Some((
                        used,
                        Candidate {
                            id,
                            metadata: row.destination.metadata(),
                        },
                    ));
                }
            }
        }
    }
    direct.sort_by_key(|(on_link, used, _)| Reverse((*on_link, *used)));
    let invite_delay = if direct.first().is_some_and(|(on_link, _, _)| *on_link)
        && invitation
            .as_ref()
            .is_some_and(|(used, _)| Some(*used) != newest_used)
    {
        LAN_GRACE
    } else {
        Duration::ZERO
    };
    Alternatives {
        direct: direct.into_iter().map(|(_, _, row)| row).collect(),
        invitation: invitation.map(|(_, row)| row),
        invite_delay,
    }
}

fn verify(
    mut candidate: Candidate,
    host_id: Uuid,
    fingerprint: [u8; 32],
    cancelled: &AtomicBool,
) -> Result<StreamRoute, String> {
    if let Some(link) = &candidate.metadata.invite_link {
        if crate::devices::Invite::parse(link)?.host_id != host_id {
            return Err(WRONG_HOST.into());
        }
    }
    // Carry out one pinned verification here, retaining both its peer and
    // the live tunnel for the stream. The raw advertisement is untrusted.
    candidate.metadata.expected_host = None;
    let (address, tunnel) = resolve_metadata(candidate.metadata, cancelled)?;
    check_cancelled(cancelled)?;
    let host = PairedHost::discover_expected_cancellable(
        &address,
        Some(host_id),
        Some(cancelled),
        WRONG_HOST,
    )?;
    if host.host_id().parse::<Uuid>().ok() != Some(host_id)
        || host.pinned_host_fingerprint() != fingerprint
    {
        return Err(WRONG_HOST.into());
    }
    confirm_paired_host(&host, Some(host_id), cancelled)?;
    Ok(StreamRoute {
        address,
        tunnel,
        expected_host: Some(host_id),
        paired_peer: Some(host),
        route_id: Some(candidate.id),
    })
}

struct StopWorkers(Arc<AtomicBool>);

impl Drop for StopWorkers {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

fn first_verified<T: Send + 'static>(
    primary: Candidate,
    alternatives: Alternatives,
    primary_grace: Duration,
    limit: Duration,
    cancelled: &AtomicBool,
    verify: impl Fn(Candidate, &AtomicBool) -> Result<T, String> + Send + Sync + 'static,
) -> Result<T, String> {
    check_cancelled(cancelled)?;
    let deadline = Instant::now() + limit;
    // Dropping the search cancels losing probes. Keep blocking OS DNS and
    // connection setup off the caller so its timeout and cancel are bounded.
    let stop = StopWorkers(Arc::new(AtomicBool::new(false)));
    let verify = Arc::new(verify);
    let (sender, receiver) = mpsc::channel();
    let spawn = |work| spawn_worker(&stop.0, &sender, &verify, work);
    // The active route gets a head start. A slow active probe stays eligible
    // while the alternatives run, so a poor link does not block the others.
    spawn(Work::Primary(primary))?;
    let mut primary_error = None;
    if !alternatives.is_empty() {
        let preferred_until = deadline.min(Instant::now() + primary_grace);
        if let Some(result) = receive(&receiver, preferred_until, cancelled)? {
            match result {
                Ok(peer) => return Ok(peer),
                Err(error) => primary_error = Some(error),
            }
        }
    }

    let direct_count = alternatives.direct.len().min(DIRECT_WORKERS);
    let direct = Arc::new(Mutex::new(VecDeque::from(alternatives.direct)));
    for _ in 0..direct_count {
        spawn(Work::Direct(direct.clone()))?;
    }
    if let Some(invite) = alternatives.invitation {
        spawn(Work::Invite(invite, alternatives.invite_delay))?;
    }
    drop(sender);

    while let Some(result) = receive(&receiver, deadline, cancelled)? {
        match result {
            Ok(peer) => return Ok(peer),
            Err(error) => primary_error = Some(error),
        }
    }
    Err(primary_error.unwrap_or_else(|| NO_ROUTE.into()))
}

enum Work {
    Primary(Candidate),
    Direct(Arc<Mutex<VecDeque<Candidate>>>),
    Invite(Candidate, Duration),
}

fn spawn_worker<T: Send + 'static>(
    stop: &Arc<AtomicBool>,
    results: &Sender<Result<T, String>>,
    verify: &Arc<impl Fn(Candidate, &AtomicBool) -> Result<T, String> + Send + Sync + 'static>,
    work: Work,
) -> Result<(), String> {
    let (stop, results, verify) = (stop.clone(), results.clone(), verify.clone());
    thread::Builder::new()
        .name("PiuLink route verifier".into())
        .spawn(move || match work {
            Work::Primary(candidate) => {
                if !stop.load(Ordering::Acquire) {
                    let _ = results.send(verify(candidate, &stop));
                }
            }
            Work::Direct(queue) => {
                while !stop.load(Ordering::Acquire) {
                    let Some(candidate) = queue.lock().ok().and_then(|mut queue| queue.pop_front())
                    else {
                        break;
                    };
                    if let Ok(peer) = verify(candidate, &stop) {
                        let _ = results.send(Ok(peer));
                        break;
                    }
                }
            }
            Work::Invite(candidate, delay) => {
                let start = Instant::now() + delay;
                while !stop.load(Ordering::Acquire) && Instant::now() < start {
                    thread::sleep(
                        PROBE_INTERVAL.min(start.saturating_duration_since(Instant::now())),
                    );
                }
                if !stop.load(Ordering::Acquire) {
                    if let Ok(peer) = verify(candidate, &stop) {
                        let _ = results.send(Ok(peer));
                    }
                }
            }
        })
        .map(drop)
        .map_err(|_| NO_WORKER.into())
}

fn receive<T>(
    receiver: &Receiver<T>,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Result<Option<T>, String> {
    loop {
        check_cancelled(cancelled)?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        match receiver.recv_timeout(PROBE_INTERVAL.min(remaining)) {
            Ok(result) => {
                check_cancelled(cancelled)?;
                return Ok(Some(result));
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::routes::StoredRoute;
    use std::sync::atomic::AtomicUsize;

    const OLD: &str = "2026-11-01T16:00:00Z";
    const NEW: &str = "2026-11-10T16:00:00Z";

    fn stored(number: u128, destination: Destination, used: Option<&str>) -> StoredRoute {
        StoredRoute {
            id: Uuid::from_u128(number).to_string(),
            label: String::new(),
            last_used: used.map(str::to_owned),
            confirmed_used: used.map(|_| true),
            destination,
        }
    }

    fn direct(address: &str) -> Destination {
        Destination::from_input(address).unwrap()
    }

    fn invitation(host: Uuid, room: &str) -> Destination {
        Destination::from_input(&format!(
            "https://directory.example/piulink/join#{}.{host}",
            room.repeat(64)
        ))
        .unwrap()
    }

    fn backup(number: u128) -> Candidate {
        Candidate {
            id: Uuid::from_u128(number),
            metadata: direct("desk.local").metadata(),
        }
    }

    #[test]
    fn fixed_migration_preserves_manual_route_and_auto_excludes_unaccepted_or_wrong_invites() {
        let host = Uuid::from_u128(42);
        let mut history = History {
            active: Uuid::from_u128(1).to_string(),
            host_id: Some(host.to_string()),
            fixed: None,
            routes: vec![
                stored(1, direct("desk.local"), Some(NEW)),
                stored(2, direct("203.0.113.7"), Some(NEW)),
                stored(3, direct("192.168.0.9"), None),
                stored(4, invitation(host, "a"), None),
                stored(5, invitation(Uuid::from_u128(99), "b"), Some(NEW)),
                stored(6, invitation(host, "c"), Some(OLD)),
                stored(7, invitation(host, "d"), None),
                stored(8, direct("127.0.0.14"), Some(NEW)),
            ],
        };
        assert!(plan_with(&history, host, |_| true).is_empty());
        history.fixed = Some(false);
        let alternatives = plan_with(&history, host, |endpoint| endpoint.host == "192.168.0.9");
        assert_eq!(
            alternatives
                .direct
                .iter()
                .map(|row| row.id.as_u128())
                .collect::<Vec<_>>(),
            vec![3, 2]
        );
        assert_eq!(alternatives.invitation.unwrap().id.as_u128(), 6);
        assert_eq!(alternatives.invite_delay, LAN_GRACE);

        let without_lan = plan_with(&history, host, |_| false);
        assert_eq!(without_lan.direct[0].id.as_u128(), 2);
        assert_eq!(without_lan.invite_delay, Duration::ZERO);

        history.routes[5].last_used = Some(NEW.into());
        assert_eq!(
            plan_with(&history, host, |_| true).invite_delay,
            Duration::ZERO
        );
    }

    #[test]
    fn verified_current_route_prevents_any_alternate_attempt() {
        let alternatives = Alternatives {
            direct: vec![backup(2)],
            invitation: Some(backup(3)),
            invite_delay: Duration::ZERO,
        };
        let result = first_verified(
            backup(1),
            alternatives,
            Duration::from_millis(500),
            Duration::from_secs(1),
            &AtomicBool::new(false),
            |candidate, _| {
                assert_eq!(candidate.id.as_u128(), 1);
                Ok(1)
            },
        );
        assert_eq!(result.unwrap(), 1);
    }

    #[test]
    fn unavailable_current_skips_rejected_alternates_and_uses_verified_peer() {
        let alternatives = Alternatives {
            direct: vec![backup(2), backup(3)],
            invitation: Some(backup(4)),
            invite_delay: Duration::from_secs(5),
        };
        let result = first_verified(
            backup(1),
            alternatives,
            Duration::from_millis(500),
            Duration::from_secs(1),
            &AtomicBool::new(false),
            |candidate, _| match candidate.id.as_u128() {
                1 => Err("offline".into()),
                2 => Err("TLS certificate mismatch".into()),
                3 => Ok(3),
                _ => panic!("the delayed invitation should be cancelled"),
            },
        );
        assert_eq!(result.unwrap(), 3);
    }

    #[test]
    fn deadline_signals_worker_shutdown_and_external_cancellation_is_preserved() {
        let stopped = Arc::new(AtomicUsize::new(0));
        let stopped_worker = stopped.clone();
        let result = first_verified::<()>(
            backup(1),
            Alternatives::empty(),
            Duration::ZERO,
            Duration::from_millis(100),
            &AtomicBool::new(false),
            move |_, stop| {
                while !stop.load(Ordering::Acquire) {
                    thread::yield_now();
                }
                stopped_worker.fetch_add(1, Ordering::Release);
                Err("worker cancelled".into())
            },
        );
        assert_eq!(result.unwrap_err(), NO_ROUTE);
        let deadline = Instant::now() + Duration::from_secs(1);
        while stopped.load(Ordering::Acquire) == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(stopped.load(Ordering::Acquire), 1);

        let cancelled = AtomicBool::new(false);
        let result = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(40));
                cancelled.store(true, Ordering::Release);
            });
            first_verified::<()>(
                backup(1),
                Alternatives::empty(),
                Duration::ZERO,
                Duration::from_secs(3),
                &cancelled,
                |_, stop| {
                    while !stop.load(Ordering::Acquire) {
                        thread::yield_now();
                    }
                    Err("worker cancelled".into())
                },
            )
        });
        assert_eq!(result.unwrap_err(), crate::devices::CANCELLED);
    }

    #[test]
    fn claimed_invite_for_other_host_is_rejected_before_connecting() {
        let host = Uuid::from_u128(42);
        let result = verify(
            Candidate {
                id: Uuid::from_u128(1),
                metadata: invitation(Uuid::from_u128(43), "a").metadata(),
            },
            host,
            [0; 32],
            &AtomicBool::new(false),
        );
        assert_eq!(result.err().as_deref(), Some(WRONG_HOST));
    }

    #[test]
    fn explicit_route_requires_the_original_pin_and_does_not_change_fixed_or_active() {
        let host = Uuid::from_u128(42);
        let other = Uuid::from_u128(43);
        let preferred = Uuid::from_u128(1);
        let chosen = Uuid::from_u128(2);
        let wrong = Uuid::from_u128(3);
        let active = direct("localhost").metadata();
        let mut history = History {
            active: preferred.to_string(),
            host_id: Some(host.to_string()),
            fixed: Some(true),
            routes: vec![
                stored(1, direct("localhost"), Some(OLD)),
                stored(2, direct("one-time.local"), Some(NEW)),
                stored(3, invitation(other, "e"), None),
            ],
        };
        let before = serde_json::to_value(&history).unwrap();
        let (candidate, original) = prepare_explicit(&history, &active, chosen, |id| {
            assert_eq!(id, host);
            Ok([17; 32])
        })
        .ok()
        .unwrap();
        assert_eq!(candidate.id, chosen);
        assert_eq!(candidate.metadata.raw_address, "one-time.local");
        assert_eq!(original, (host, [17; 32]));
        let accepted = first_verified(
            candidate,
            Alternatives::empty(),
            Duration::ZERO,
            Duration::from_secs(1),
            &AtomicBool::new(false),
            |verified, _| Ok(verified.id),
        );
        assert_eq!(accepted.unwrap(), chosen);
        assert_eq!(serde_json::to_value(&history).unwrap(), before);

        let rejected = prepare_explicit(&history, &active, wrong, |_| panic!("wrong Host"));
        assert_eq!(rejected.err().as_deref(), Some(WRONG_HOST));
        let rejected = prepare_explicit(&history, &active, chosen, |_| Err("missing pin".into()));
        assert_eq!(rejected.err().as_deref(), Some(NO_ORIGINAL_PAIR));
        history.host_id = None;
        let rejected = prepare_explicit(&history, &active, chosen, |_| panic!("unpaired"));
        assert_eq!(rejected.err().as_deref(), Some(NO_ORIGINAL_PAIR));
    }

    #[test]
    fn a_pending_fallback_cannot_override_a_new_fixed_mode_or_replaced_route() {
        let host = Uuid::from_u128(42);
        let alternate = Uuid::from_u128(2);
        let seed = || History {
            active: Uuid::from_u128(1).to_string(),
            host_id: Some(host.to_string()),
            fixed: Some(false),
            routes: vec![
                stored(1, direct("old.local"), None),
                stored(2, direct("alternate.local"), Some(NEW)),
            ],
        };
        let snapshot = seed();
        let mut latest = seed();
        latest.routes[1].label = "Home network".into();
        assert!(validate_selection(&snapshot, &latest, alternate, host).is_ok());

        latest.fixed = Some(true);
        assert_eq!(
            validate_selection(&snapshot, &latest, alternate, host).unwrap_err(),
            CHANGED
        );
        latest.fixed = Some(false);
        latest.routes[1].destination = direct("changed.local");
        assert_eq!(
            validate_selection(&snapshot, &latest, alternate, host).unwrap_err(),
            CHANGED
        );
        latest.routes.pop();
        assert_eq!(
            validate_selection(&snapshot, &latest, alternate, host).unwrap_err(),
            CHANGED
        );
    }
}
