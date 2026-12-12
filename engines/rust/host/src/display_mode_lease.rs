use super::ccd::{self, identity, sdk, validate_current_database};
use crate::{
    engine_config::display_preparation::{self, Preparation},
    display_release::DisplayRetry,
    engine_config::display_remap::{ModeChange, RefreshRate},
};
use anyhow::{ensure, Context, Result};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs, io, io::Write, path::PathBuf};
use windows_sys::Win32::Devices::Display::*;

#[derive(Clone)]
struct Topology {
    paths: Vec<DISPLAYCONFIG_PATH_INFO>,
    modes: Vec<DISPLAYCONFIG_MODE_INFO>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
struct ActiveMode {
    route: [u32; 6],
    size: [u32; 2],
    position: [i32; 2],
    orientation: [i32; 4],
    refresh: RefreshRate,
}

pub struct ModeLease {
    before: Topology,
    pending: PendingMode,
    recovery: ModeRecovery,
}

type DisplayTarget = [u32; 3];

#[derive(Debug)]
struct MissingDisplay;

impl std::fmt::Display for MissingDisplay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("waiting for a recorded display to become available")
    }
}

impl std::error::Error for MissingDisplay {}

#[derive(Default)]
pub(crate) struct ModeRetry(DisplayRetry<DisplayTarget>);

impl ModeRetry {
    /// Returns true when the journal has been resolved or no longer exists.
    pub fn attempt(&mut self, lease: Option<ModeLease>) -> Result<bool> {
        let (recovery, before, pending) = if let Some(lease) = lease {
            (lease.recovery, Some(lease.before), lease.pending)
        } else {
            let Some(recovery) = ModeRecovery::open_pending()? else {
                return Ok(true);
            };
            let Some(pending) = recovery.read()? else {
                return Ok(true);
            };
            (recovery, None, pending)
        };
        let devices = Topology::available_devices()?;
        if !self.0.should_attempt(&devices) {
            return Ok(false);
        }
        // A failed validation of Windows' own configuration means that CCD
        // is temporarily unavailable. Retry without waiting for a new device.
        validate_current_database()?;
        match recovery.restore(&pending, before) {
            Ok(()) => Ok(true),
            Err(error) => {
                if error.is::<MissingDisplay>() {
                    self.0.wait_for_change(devices);
                }
                Err(error)
            }
        }
    }
}

impl ModeLease {
    pub fn apply(
        output: Option<&str>,
        adapter: Option<&str>,
        change: Option<ModeChange>,
        ensure_primary: bool,
    ) -> Result<Option<Self>> {
        let recovery = ModeRecovery::lock(ModeRecovery::path()?)?;
        recovery.restore_interrupted()?;
        let before = Topology::read()?;
        let baseline = before.active_modes()?;
        let selected = if ensure_primary && (output.is_some() || change.is_none()) {
            before.primary_selection(&baseline, output)?
        } else {
            let (_, output) = super::capture_target(output, adapter)?
                .context("selected display is unavailable for mode remapping")?;
            before.find_source(&super::text(&output.desc.DeviceName))?
        };
        let name = ccd::source_name(&before.paths[selected])?;
        let original = baseline[selected];
        let size = change
            .and_then(|change| change.resolution)
            .unwrap_or(original.size);
        let refresh = change
            .and_then(|change| change.refresh_rate)
            .unwrap_or(original.refresh);
        let primary = ensure_primary && output.is_some() && original.position != [0, 0];
        ensure!(
            change.is_none()
                || (size[0] != 0 && size[1] != 0 && refresh.numerator != 0 && refresh.denominator != 0),
            "cannot apply a zero display mode"
        );
        let remap = !original.is_mode(size, refresh);
        if !primary && !remap {
            if ensure_primary && original.position == [0, 0] {
                eprintln!("Display already primary: {name}");
            }
            return Ok(None);
        }

        let mut pending = PendingMode {
            baseline: baseline.clone(),
            selected,
            resolution: size,
            refresh,
            primary,
            applied: None,
        };
        let mut proposed = before.clone();
        pending.prepare(&mut proposed, false)?;
        proposed.write(SDC_VALIDATE).context("validating the display change")?;
        recovery.record(&pending)?;
        if Topology::read()?.active_modes()? != baseline {
            recovery.archive()?;
            anyhow::bail!("desktop changed during display mode validation");
        }
        if let Err(error) = proposed.write(SDC_APPLY) {
            if let Err(recovery_error) = recovery.restore_interrupted() {
                eprintln!("Display remapping recovery pending: {recovery_error:#}");
            }
            return Err(error).context("applying the display change");
        }
        let readback = Topology::read().and_then(|topology| topology.active_modes());
        match readback {
            Ok(applied) if pending.owns(&applied) => {
                pending.applied = Some(applied);
                if let Err(error) = recovery.record(&pending) {
                    eprintln!("Display remapping exact readback could not be saved: {error:#}");
                }
                if remap {
                    eprintln!(
                        "Display remapped: {name} {}x{} at {}/{} Hz",
                        size[0], size[1], refresh.numerator, refresh.denominator
                    );
                }
                if primary {
                    eprintln!("Display selected as primary: {name}");
                }
                Ok(Some(Self {
                    before,
                    pending,
                    recovery,
                }))
            }
            result => {
                if result
                    .as_ref()
                    .is_ok_and(|current| same_routes(&baseline, current, primary))
                {
                    before
                        .write(SDC_APPLY)
                        .context("rolling back a mismatched display mode")?;
                    ensure!(
                        same_layout(&baseline, &Topology::read()?.active_modes()?, primary),
                        "display mode rollback readback did not match"
                    );
                    recovery.clear()?;
                }
                result.context("reading the mapped display mode")?;
                anyhow::bail!("Windows did not apply the requested display mode without changing other outputs")
            }
        }
    }

    pub(crate) fn restore(self) -> Result<()> {
        self.recovery.restore(&self.pending, Some(self.before))
    }

    pub(crate) fn still_applied(&self) -> bool {
        Topology::read()
            .and_then(|topology| topology.active_modes())
            .is_ok_and(|current| self.pending.owns(&current))
    }

    pub fn recover_pending() -> Result<()> {
        if let Some(recovery) = ModeRecovery::open_pending()? {
            recovery.restore_interrupted()?;
        }
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
struct PendingMode {
    baseline: Vec<ActiveMode>,
    selected: usize,
    resolution: [u32; 2],
    refresh: RefreshRate,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    primary: bool,
    applied: Option<Vec<ActiveMode>>,
}

impl PendingMode {
    fn original(&self) -> Result<&ActiveMode> {
        self.baseline.get(self.selected).context("invalid display recovery entry")
    }

    fn prepare(&self, topology: &mut Topology, restore: bool) -> Result<()> {
        let original = self.original()?;
        let selected = if restore && self.primary {
            topology
                .active_modes()?
                .iter()
                .position(|mode| mode.route == original.route)
                .context("the recorded primary display route is unavailable")?
        } else {
            self.selected
        };
        if self.primary {
            topology.move_origin(selected, if restore { original.position } else { [0, 0] })?;
        }
        if !original.is_mode(self.resolution, self.refresh) {
            let (size, refresh) = if restore {
                (original.size, original.refresh)
            } else {
                (self.resolution, self.refresh)
            };
            topology.change_mode(selected, size, refresh)?;
        }
        Ok(())
    }

    fn owns(&self, current: &[ActiveMode]) -> bool {
        if let Some(applied) = &self.applied {
            return same_layout(applied, current, self.primary);
        }
        matching_change(
            &self.baseline,
            current,
            self.selected,
            self.resolution,
            self.refresh,
            self.primary,
        )
    }
}

impl ActiveMode {
    fn is_mode(&self, size: [u32; 2], refresh: RefreshRate) -> bool {
        self.size == size && (self.refresh == refresh || rate_matches(self.refresh, refresh))
    }
}

struct ModeRecovery {
    _lock: fs::File,
    path: PathBuf,
}

impl ModeRecovery {
    fn path() -> Result<PathBuf> {
        Ok(PathBuf::from(std::env::var_os("LOCALAPPDATA").context("missing LocalAppData")?)
            .join("PiuLink")
            .join("RustDisplayModeRecovery")
            .join("mode.json"))
    }

    fn lock(path: PathBuf) -> Result<Self> {
        let directory = path.parent().context("missing display recovery directory")?;
        fs::create_dir_all(directory)?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join("mode.lock"))?;
        lock.try_lock_exclusive().context("display mode is owned by another Host")?;
        Ok(Self { _lock: lock, path })
    }

    fn open_pending() -> Result<Option<Self>> {
        let path = Self::path()?;
        path.try_exists()?.then(|| Self::lock(path)).transpose()
    }

    fn record(&self, pending: &PendingMode) -> Result<()> {
        let mut temporary = tempfile::NamedTempFile::new_in(self.path.parent().unwrap())?;
        serde_json::to_writer(&mut temporary, pending)?;
        temporary.flush()?;
        temporary.as_file().sync_all()?;
        temporary.persist(&self.path)?;
        Ok(())
    }

    fn clear(&self) -> Result<()> {
        fs::remove_file(&self.path)?;
        Ok(())
    }

    fn archive(&self) -> Result<()> {
        let leaf = format!("superseded-{}.json", uuid::Uuid::new_v4().simple());
        fs::rename(&self.path, self.path.with_file_name(leaf))?;
        eprintln!("Display remapping left the externally changed desktop in place");
        Ok(())
    }

    fn read(&self) -> Result<Option<PendingMode>> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        Ok(Some(serde_json::from_slice(&bytes)?))
    }

    fn restore_interrupted(&self) -> Result<()> {
        if let Some(pending) = self.read()? {
            self.restore(&pending, None)?;
        }
        Ok(())
    }

    fn restore(&self, pending: &PendingMode, before: Option<Topology>) -> Result<()> {
        pending.original()?;
        let topology = Topology::read()?;
        let current = topology.active_modes()?;
        if same_layout(&pending.baseline, &current, pending.primary) {
            return self.clear();
        }
        if !pending.owns(&current) {
            let available = Topology::available_devices()?;
            ensure!(
                pending
                    .baseline
                    .iter()
                    .all(|mode| available.contains(&[mode.route[3], mode.route[4], mode.route[5]])),
                MissingDisplay
            );
            return self.archive();
        }
        let proposed = if let Some(before) = before {
            before
        } else {
            let mut proposed = topology;
            pending.prepare(&mut proposed, true)?;
            proposed
        };
        proposed.write(SDC_VALIDATE)?;
        ensure!(
            same_layout(&current, &Topology::read()?.active_modes()?, pending.primary),
            "desktop changed during recovery"
        );
        proposed.write(SDC_APPLY)?;
        ensure!(
            same_layout(&pending.baseline, &Topology::read()?.active_modes()?, pending.primary),
            "display mode recovery readback did not match"
        );
        self.clear()?;
        eprintln!("Display remapping recovered the previous output mode");
        Ok(())
    }
}

fn rate_matches(actual: RefreshRate, requested: RefreshRate) -> bool {
    if actual.denominator == 0 || requested.denominator == 0 {
        return false;
    }
    let left = u128::from(actual.numerator) * u128::from(requested.denominator);
    let right = u128::from(requested.numerator) * u128::from(actual.denominator);
    // Driver timing may differ slightly from a decimal rate printed by Windows.
    left.abs_diff(right) * 100 <= u128::from(actual.denominator) * u128::from(requested.denominator)
}

fn routes_match(
    before: &[ActiveMode],
    after: &[ActiveMode],
    unordered: bool,
    compare: impl Fn(usize, &ActiveMode, &ActiveMode) -> bool,
) -> bool {
    before.len() == after.len()
        && before.iter().enumerate().all(|(index, old)| {
            let new = if unordered {
                after.iter().find(|new| new.route == old.route)
            } else {
                after.get(index)
            };
            new.is_some_and(|new| old.route == new.route && compare(index, old, new))
        })
}

fn same_routes(before: &[ActiveMode], after: &[ActiveMode], unordered: bool) -> bool {
    routes_match(before, after, unordered, |_, _, _| true)
}

fn same_layout(before: &[ActiveMode], after: &[ActiveMode], unordered: bool) -> bool {
    routes_match(before, after, unordered, |_, old, new| old == new)
}

fn matching_change(
    before: &[ActiveMode],
    after: &[ActiveMode],
    selected: usize,
    size: [u32; 2],
    refresh: RefreshRate,
    primary: bool,
) -> bool {
    let Some(target) = before.get(selected) else {
        return false;
    };
    let origin = if primary { target.position } else { [0, 0] };
    routes_match(before, after, primary, |index, old, new| {
        let Some(position) = reposition(old.position, origin, [0, 0]) else {
            return false;
        };
        let old = ActiveMode { position, ..*old };
        if index == selected && !old.is_mode(size, refresh) {
            old.position == new.position
                && old.orientation[..2] == new.orientation[..2]
                && new.is_mode(size, refresh)
        } else {
            old == *new
        }
    })
}

fn reposition(position: [i32; 2], from: [i32; 2], to: [i32; 2]) -> Option<[i32; 2]> {
    let axis = |i: usize| {
        i32::try_from(i64::from(position[i]) - i64::from(from[i]) + i64::from(to[i])).ok()
    };
    Some([axis(0)?, axis(1)?])
}

impl Topology {
    fn read() -> Result<Self> {
        Self::query(QDC_ONLY_ACTIVE_PATHS)
    }

    fn available_devices() -> Result<BTreeSet<DisplayTarget>> {
        Ok(Self::query(QDC_ALL_PATHS)?
            .paths
            .into_iter()
            .filter(|path| path.targetInfo.targetAvailable != 0)
            .map(|path| identity(path.targetInfo.adapterId, path.targetInfo.id))
            .collect())
    }

    fn query(flags: QUERY_DISPLAY_CONFIG_FLAGS) -> Result<Self> {
        let (paths, modes) = ccd::query(flags)?;
        Ok(Self { paths, modes })
    }

    fn find_source(&self, name: &str) -> Result<usize> {
        let mut selected = None;
        for (index, path) in self.paths.iter().enumerate() {
            if ccd::source_name(path)?.eq_ignore_ascii_case(name) {
                ensure!(
                    selected.is_none(),
                    "the capture source drives more than one active display"
                );
                selected = Some(index);
            }
        }
        selected.context("the capture output has no active Windows display path")
    }

    fn primary_selection(&self, states: &[ActiveMode], output: Option<&str>) -> Result<usize> {
        let mut positions = Vec::<[i32; 2]>::new();
        let mut groups = Vec::<Vec<String>>::new();
        let mut primary = BTreeSet::new();
        let mut devices = Vec::with_capacity(self.paths.len());
        for (path, state) in self.paths.iter().zip(states) {
            let interface = ccd::monitor_path(path)?;
            ensure!(!interface.is_empty(), "the active display has no monitor interface");
            let metadata = super::instance_and_edid(&interface);
            let id = super::display_id(&interface, metadata.as_ref());
            ensure!(!devices.contains(&id), "duplicate active display identity");
            if let Some(index) = positions.iter().position(|position| *position == state.position) {
                groups[index].push(id.clone());
            } else {
                positions.push(state.position);
                groups.push(vec![id.clone()]);
            }
            if state.position == [0, 0] {
                primary.insert(id.clone());
            }
            devices.push(id);
        }
        ensure!(!primary.is_empty(), "no primary display in the current desktop");
        let requested = output.map(|value| uuid::Uuid::parse_str(value).map(|id| id.braced().to_string())).transpose()?;
        let (proposed, target, _) = display_preparation::prepare(Preparation::Primary, requested.as_ref(), &primary, groups.clone())
            .context("no display to make primary")?;
        ensure!(proposed == groups, "the selected display must be active before making it primary");
        devices.iter().position(|id| *id == target).context("the selected display is unavailable")
    }

    fn move_origin(&mut self, selected: usize, position: [i32; 2]) -> Result<()> {
        let selected = self.paths.get(selected).context("missing primary display path")?;
        let index = self.source_index(selected)?;
        let origin = unsafe { self.modes[index].Anonymous.sourceMode.position };
        let indices = self.paths.iter().map(|path| self.source_index(path)).collect::<Result<BTreeSet<_>>>()?;
        for index in indices {
            let source = unsafe { &mut self.modes[index].Anonymous.sourceMode };
            let [x, y] = reposition([source.position.x, source.position.y], [origin.x, origin.y], position)
                .context("the new primary display origin overflows CCD coordinates")?;
            source.position.x = x;
            source.position.y = y;
        }
        Ok(())
    }

    fn source_index(&self, path: &DISPLAYCONFIG_PATH_INFO) -> Result<usize> {
        let index = unsafe { path.sourceInfo.Anonymous.modeInfoIdx } as usize;
        let mode = self.modes.get(index).context("missing source mode")?;
        ensure!(
            mode.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE
                && identity(mode.adapterId, mode.id)
                    == identity(path.sourceInfo.adapterId, path.sourceInfo.id),
            "unexpected source mode identity"
        );
        Ok(index)
    }

    fn active_modes(&self) -> Result<Vec<ActiveMode>> {
        self.paths
            .iter()
            .map(|path| {
                let source = unsafe { self.modes[self.source_index(path)?].Anonymous.sourceMode };
                let target = &path.targetInfo;
                let timing = target.refreshRate;
                let s = identity(path.sourceInfo.adapterId, path.sourceInfo.id);
                let t = identity(target.adapterId, target.id);
                Ok(ActiveMode {
                    route: [s[0], s[1], s[2], t[0], t[1], t[2]],
                    size: [source.width, source.height],
                    position: [source.position.x, source.position.y],
                    orientation: [
                        target.rotation,
                        source.pixelFormat,
                        target.scaling,
                        target.scanLineOrdering,
                    ],
                    refresh: RefreshRate {
                        numerator: timing.Numerator,
                        denominator: timing.Denominator,
                    },
                })
            })
            .collect()
    }

    fn change_mode(&mut self, selected: usize, size: [u32; 2], refresh: RefreshRate) -> Result<()> {
        let source = self.source_index(&self.paths[selected])?;
        ensure!(
            self.paths
                .iter()
                .enumerate()
                .all(|(index, path)| index == selected
                    || (unsafe { path.sourceInfo.Anonymous.modeInfoIdx }) as usize != source),
            "display remapping cannot change a shared source mode"
        );
        let source = unsafe { &mut self.modes[source].Anonymous.sourceMode };
        [source.width, source.height] = size;
        let target_index = unsafe { self.paths[selected].targetInfo.Anonymous.modeInfoIdx };
        if let Some(mode) = self.modes.get(target_index as usize) {
            let target = &self.paths[selected].targetInfo;
            ensure!(
                mode.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_TARGET
                    && identity(mode.adapterId, mode.id) == identity(target.adapterId, target.id),
                "unexpected target mode identity"
            );
            self.modes.remove(target_index as usize);
            for path in &mut self.paths {
                let source = unsafe { &mut path.sourceInfo.Anonymous.modeInfoIdx };
                let target = unsafe { &mut path.targetInfo.Anonymous.modeInfoIdx };
                for index in [source, target] {
                    if *index > target_index && *index != u32::MAX {
                        *index -= 1;
                    }
                }
            }
        } else {
            ensure!(target_index == u32::MAX, "missing target mode");
        }
        let target = &mut self.paths[selected].targetInfo;
        // A supplied target mode would take precedence over refreshRate.
        // Keep the source and the other paths, and let CCD choose a matching video timing.
        target.Anonymous.modeInfoIdx = u32::MAX;
        target.refreshRate = DISPLAYCONFIG_RATIONAL {
            Numerator: refresh.numerator,
            Denominator: refresh.denominator,
        };
        Ok(())
    }

    fn write(&self, operation: SET_DISPLAY_CONFIG_FLAGS) -> Result<()> {
        sdk(unsafe {
            SetDisplayConfig(
                self.paths.len() as u32,
                self.paths.as_ptr(),
                self.modes.len() as u32,
                self.modes.as_ptr(),
                SDC_USE_SUPPLIED_DISPLAY_CONFIG | operation,
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_owns_only_the_intended_or_committed_mode() {
        let refresh = RefreshRate { numerator: 60, denominator: 1 };
        let original = ActiveMode {
            route: [1, 2, 3, 4, 5, 6],
            size: [3840, 2160],
            position: [0, 0],
            orientation: [1, 4, 1, 1],
            refresh: RefreshRate { numerator: 160, denominator: 1 },
        };
        let other = ActiveMode {
            route: [7, 8, 9, 10, 11, 12],
            position: [-2560, 379],
            ..original
        };
        let mut pending = PendingMode {
            baseline: vec![original, other],
            selected: 0,
            resolution: [1920, 1080],
            refresh,
            primary: false,
            applied: None,
        };
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("mode.json");
        let journal = ModeRecovery::lock(path.clone()).unwrap();
        assert!(ModeRecovery::lock(path.clone()).is_err());
        journal.record(&pending).unwrap();
        let applied = ActiveMode { size: pending.resolution, refresh, ..original };
        let moved = ActiveMode { position: [-2560, 0], ..other };
        let near_refresh = ActiveMode {
            refresh: RefreshRate { numerator: 60001, denominator: 1000 },
            ..applied
        };
        let recoverable: PendingMode = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(recoverable.owns(&[applied, other]));
        assert!(recoverable.owns(&[near_refresh, other]));
        assert!(!recoverable.owns(&[applied, moved]));
        assert!(!recoverable.owns(&[other, applied]));
        pending.applied = Some(vec![applied, other]);
        journal.record(&pending).unwrap();
        let committed: PendingMode = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(committed.owns(&[applied, other]));
        assert!(!committed.owns(&[near_refresh, other]));
        assert!(!committed.owns(&[applied, moved]));
        journal.archive().unwrap();
        assert!(!path.exists());
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
    }

    fn two_display_topology() -> Topology {
        let make_source = |id| DISPLAYCONFIG_MODE_INFO {
            infoType: DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
            id,
            Anonymous: DISPLAYCONFIG_MODE_INFO_0 {
                sourceMode: DISPLAYCONFIG_SOURCE_MODE {
                    width: 1920,
                    height: 1080,
                    ..Default::default()
                },
            },
            ..Default::default()
        };
        let make_path = |id| DISPLAYCONFIG_PATH_INFO {
            sourceInfo: DISPLAYCONFIG_PATH_SOURCE_INFO {
                id,
                Anonymous: DISPLAYCONFIG_PATH_SOURCE_INFO_0 { modeInfoIdx: id },
                ..Default::default()
            },
            targetInfo: DISPLAYCONFIG_PATH_TARGET_INFO {
                id,
                Anonymous: DISPLAYCONFIG_PATH_TARGET_INFO_0 {
                    modeInfoIdx: id + 2,
                },
                refreshRate: DISPLAYCONFIG_RATIONAL {
                    Numerator: 60,
                    Denominator: 1,
                },
                ..Default::default()
            },
            ..Default::default()
        };
        Topology {
            paths: vec![make_path(0), make_path(1)],
            modes: vec![
                make_source(0),
                make_source(1),
                DISPLAYCONFIG_MODE_INFO {
                    infoType: DISPLAYCONFIG_MODE_INFO_TYPE_TARGET,
                    ..Default::default()
                },
                DISPLAYCONFIG_MODE_INFO {
                    infoType: DISPLAYCONFIG_MODE_INFO_TYPE_TARGET,
                    id: 1,
                    ..Default::default()
                },
            ],
        }
    }

    #[test]
    fn a_mapped_mode_keeps_other_paths_and_preserves_fractional_timing() {
        let before = two_display_topology();
        let mut updated = before.clone();
        let refresh = RefreshRate {
            numerator: 5994,
            denominator: 100,
        };
        updated.change_mode(1, [1280, 720], refresh).unwrap();
        let active = updated.active_modes().unwrap();
        assert!(matching_change(
            &before.active_modes().unwrap(),
            &active,
            1,
            [1280, 720],
            refresh,
            false,
        ));
        assert_eq!(
            unsafe { updated.paths[1].targetInfo.Anonymous.modeInfoIdx },
            u32::MAX
        );
        assert!(rate_matches(
            RefreshRate {
                numerator: 60000,
                denominator: 1001
            },
            refresh
        ));
        assert!(!rate_matches(
            RefreshRate {
                numerator: 60,
                denominator: 1
            },
            refresh
        ));
        updated.paths[0].targetInfo.refreshRate.Numerator = 75;
        assert!(!matching_change(
            &before.active_modes().unwrap(),
            &updated.active_modes().unwrap(),
            1,
            [1280, 720],
            refresh,
            false,
        ));
        updated.paths[0].sourceInfo.Anonymous.modeInfoIdx = 1;
        assert!(updated.change_mode(1, [1280, 720], refresh).is_err());
    }

    #[test]
    fn recovery_recenters_mirrored_sources_once_and_tolerates_ccd_order_changes() {
        let mut before = two_display_topology();
        let mode = unsafe { &mut before.modes[1].Anonymous.sourceMode };
        mode.position.x = -1600;
        mode.position.y = 550;
        let mut mirror = before.paths[1];
        mirror.targetInfo.id = 2;
        before.paths.push(mirror);
        let expected = before.active_modes().unwrap();
        let pending = PendingMode {
            baseline: expected.clone(),
            selected: 1,
            resolution: expected[1].size,
            refresh: expected[1].refresh,
            primary: true,
            applied: None,
        };
        let mut current = before.clone();
        pending.prepare(&mut current, false).unwrap();
        assert_eq!(
            current.active_modes().unwrap().iter().map(|mode| mode.position).collect::<Vec<_>>(),
            [[1600, -550], [0, 0], [0, 0]]
        );
        current.paths.swap(0, 2);
        let persisted: PendingMode = serde_json::from_str(&serde_json::to_string(&pending).unwrap()).unwrap();
        assert!(persisted.owns(&current.active_modes().unwrap()));
        let mut foreign = current.active_modes().unwrap();
        foreign[0].position[0] = 1;
        assert!(!persisted.owns(&foreign));
        persisted.prepare(&mut current, true).unwrap();
        assert!(same_layout(&expected, &current.active_modes().unwrap(), true));
    }

    #[test]
    #[ignore = "requires the interactive Windows display desktop"]
    fn windows_validates_rebuilding_capture_timing_without_applying_it() {
        let (_, output) = super::super::capture_target(None, None).unwrap().unwrap();
        let descriptor = output.desc;
        let before = Topology::read().unwrap();
        let baseline = before.active_modes().unwrap();
        let index = before
            .find_source(&super::super::text(&descriptor.DeviceName))
            .unwrap();
        let current = baseline[index];
        let mut proposed = before.clone();
        before
            .write(SDC_VALIDATE)
            .context("validating the unchanged topology")
            .unwrap();
        proposed
            .change_mode(index, current.size, current.refresh)
            .unwrap();
        proposed
            .write(SDC_VALIDATE)
            .context("validating with the rebuilt capture timing")
            .unwrap();
        let alternative = [60, 120, 50, 30].into_iter().find(|&rate| {
            let rate = RefreshRate {
                numerator: rate,
                denominator: 1,
            };
            if rate_matches(current.refresh, rate) {
                return false;
            }
            let mut changed = before.clone();
            changed.change_mode(index, current.size, rate).unwrap();
            changed.write(SDC_VALIDATE).is_ok()
        });
        eprintln!(
            "Current capture timing: {}/{}, validated alternative: {alternative:?}",
            current.refresh.numerator, current.refresh.denominator
        );
        assert!(
            alternative.is_some(),
            "Windows did not validate an alternate refresh rate"
        );
        assert_eq!(Topology::read().unwrap().active_modes().unwrap(), baseline);
    }
}
