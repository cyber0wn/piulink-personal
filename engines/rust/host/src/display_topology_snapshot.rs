use super::ccd;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, ptr::null};
use windows_sys::Win32::{
    Devices::Display::*,
    Foundation::{LUID, POINTL},
};

type Endpoint = [u32; 3];

#[derive(Deserialize, Serialize)]
pub(super) struct Snapshot {
    paths: Vec<Path>,
}

#[derive(Deserialize, Serialize)]
struct Path {
    device: String,
    interface: String,
    source: Endpoint,
    target: Endpoint,
    geometry: Geometry,
    timing: [u32; 2],
    orientation: [i32; 4],
    signal: Option<Signal>,
    flags: u32,
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
struct Geometry {
    size: [u32; 2],
    position: [i32; 2],
    pixel_format: i32,
}

#[derive(Deserialize, Serialize)]
struct Signal {
    pixel_rate: u64,
    hsync: [u32; 2],
    vsync: [u32; 2],
    active_size: [u32; 2],
    total_size: [u32; 2],
    standard: u32,
    scanline: i32,
}

enum RestorePlan {
    Supplied(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>),
    Database,
}

impl Snapshot {
    pub(super) fn read() -> Result<Self> {
        Self::read_flags(QDC_ONLY_ACTIVE_PATHS)
    }

    fn read_flags(flags: u32) -> Result<Self> {
        let (paths, modes) = ccd::query(flags)?;
        ensure!(
            !paths.is_empty(),
            "Windows returned no active display paths"
        );
        let mut result = Vec::with_capacity(paths.len());
        for path in paths {
            let source = ccd::identity(path.sourceInfo.adapterId, path.sourceInfo.id);
            let target = ccd::identity(path.targetInfo.adapterId, path.targetInfo.id);
            let interface = ccd::monitor_path(&path)?;
            ensure!(
                !interface.is_empty(),
                "an active output has no monitor interface"
            );
            let device =
                super::display_id(&interface, super::instance_and_edid(&interface).as_ref());
            ensure!(
                !result.iter().any(|saved: &Path| saved.device == device),
                "the active layout repeats a display identity"
            );
            let source_mode = read_mode(
                &modes,
                unsafe { path.sourceInfo.Anonymous.modeInfoIdx },
                DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
                source,
            )?
            .context("display path is missing its source geometry")?;
            let mode = unsafe { source_mode.Anonymous.sourceMode };
            let signal = read_mode(
                &modes,
                unsafe { path.targetInfo.Anonymous.modeInfoIdx },
                DISPLAYCONFIG_MODE_INFO_TYPE_TARGET,
                target,
            )?
            .map(|mode| {
                Signal::from_native(unsafe { mode.Anonymous.targetMode.targetVideoSignalInfo })
            });
            let target_info = &path.targetInfo;
            result.push(Path {
                device,
                interface,
                source,
                target,
                geometry: Geometry {
                    size: [mode.width, mode.height],
                    position: [mode.position.x, mode.position.y],
                    pixel_format: mode.pixelFormat,
                },
                timing: rational_parts(target_info.refreshRate),
                orientation: [
                    target_info.outputTechnology,
                    target_info.rotation,
                    target_info.scaling,
                    target_info.scanLineOrdering,
                ],
                signal,
                flags: path.flags,
            });
        }
        Ok(Self { paths: result })
    }

    pub(super) fn groups(&self) -> Vec<Vec<String>> {
        let mut origins = Vec::new();
        let mut groups = Vec::<Vec<String>>::new();
        for path in &self.paths {
            let origin = path.geometry.position;
            if let Some(index) = origins.iter().position(|saved| *saved == origin) {
                groups[index].push(path.device.clone());
            } else {
                origins.push(origin);
                groups.push(vec![path.device.clone()]);
            }
        }
        groups
    }

    pub(super) fn primary(&self) -> impl Iterator<Item = String> + '_ {
        self.paths
            .iter()
            .filter(|path| path.geometry.position == [0, 0])
            .map(|path| path.device.clone())
    }

    pub(super) fn same_layout(&self, other: &Self) -> bool {
        self.paths.len() == other.paths.len()
            && self.paths.iter().all(|old| {
                other.paths.iter().any(|new| {
                    old.device == new.device
                        && old.interface == new.interface
                        && old.source == new.source
                        && old.target == new.target
                        && old.geometry == new.geometry
                        && old.timing == new.timing
                        && old.orientation == new.orientation
                })
            })
    }

    pub(super) fn same_positions(&self, other: &Self) -> bool {
        self.paths.len() == other.paths.len() && self.paths.iter().all(|expected| {
            other.paths.iter().any(|path| path.device == expected.device
                && path.geometry.position == expected.geometry.position)
        })
    }

    pub(super) fn available(&self) -> Result<bool> {
        let all = ccd::query(QDC_ALL_PATHS)?.0;
        Ok(self.paths.iter().all(|saved| {
            all.iter().any(|path| {
                path.targetInfo.targetAvailable == 1
                    && ccd::identity(path.sourceInfo.adapterId, path.sourceInfo.id) == saved.source
                    && ccd::identity(path.targetInfo.adapterId, path.targetInfo.id) == saved.target
                    && ccd::monitor_path(path).is_ok_and(|name| name == saved.interface)
            })
        }))
    }

    pub(super) fn restore(&self, observed: &Self) -> Result<()> {
        ensure!(
            self.available()?,
            "a recorded display path is temporarily unavailable"
        );
        let plan = self.restore_plan()?;
        ensure!(
            observed.same_layout(&Self::read()?),
            "display layout changed during recovery"
        );
        if matches!(&plan, RestorePlan::Database) {
            self.confirm_database()?;
        }
        plan.perform(SDC_APPLY)?;
        ensure!(
            self.same_layout(&Self::read()?),
            "display recovery readback differs from the original layout"
        );
        Ok(())
    }

    pub(super) fn validate_recovery(&self) -> Result<()> {
        self.restore_plan().map(drop)
    }

    fn confirm_database(&self) -> Result<()> {
        ensure!(
            self.same_layout(&Self::read_flags(QDC_DATABASE_CURRENT)?),
            "Windows' saved display configuration differs from the recorded baseline"
        );
        Ok(())
    }

    fn restore_plan(&self) -> Result<RestorePlan> {
        let (paths, modes) = self.native()?;
        let supplied = RestorePlan::Supplied(paths, modes);
        if supplied.perform(SDC_VALIDATE).is_ok() {
            return Ok(supplied);
        }
        // Only reuse the saved database if it represents this exact baseline.
        self.confirm_database()?;
        RestorePlan::Database.perform(SDC_VALIDATE)?;
        Ok(RestorePlan::Database)
    }

    fn native(&self) -> Result<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>)> {
        ensure!(
            !self.paths.is_empty(),
            "display recovery contains no active paths"
        );
        let mut paths = Vec::with_capacity(self.paths.len());
        let mut modes = Vec::new();
        let mut sources = BTreeMap::new();
        for saved in &self.paths {
            let source = if let Some(&(source, geometry)) = sources.get(&saved.source) {
                ensure!(
                    geometry == saved.geometry,
                    "mirrored paths disagree on their shared source"
                );
                source
            } else {
                let index = modes.len().try_into()?;
                sources.insert(saved.source, (index, saved.geometry));
                modes.push(mode_record(
                    DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
                    saved.source,
                    DISPLAYCONFIG_MODE_INFO_0 {
                        sourceMode: DISPLAYCONFIG_SOURCE_MODE {
                            width: saved.geometry.size[0],
                            height: saved.geometry.size[1],
                            pixelFormat: saved.geometry.pixel_format,
                            position: POINTL {
                                x: saved.geometry.position[0],
                                y: saved.geometry.position[1],
                            },
                        },
                    },
                ));
                index
            };
            let target = if let Some(signal) = &saved.signal {
                let index = modes.len().try_into()?;
                modes.push(mode_record(
                    DISPLAYCONFIG_MODE_INFO_TYPE_TARGET,
                    saved.target,
                    DISPLAYCONFIG_MODE_INFO_0 {
                        targetMode: DISPLAYCONFIG_TARGET_MODE {
                            targetVideoSignalInfo: signal.native(),
                        },
                    },
                ));
                index
            } else {
                u32::MAX
            };
            paths.push(DISPLAYCONFIG_PATH_INFO {
                flags: saved.flags,
                sourceInfo: DISPLAYCONFIG_PATH_SOURCE_INFO {
                    adapterId: adapter(saved.source),
                    id: saved.source[2],
                    Anonymous: DISPLAYCONFIG_PATH_SOURCE_INFO_0 {
                        modeInfoIdx: source,
                    },
                    statusFlags: 0,
                },
                targetInfo: DISPLAYCONFIG_PATH_TARGET_INFO {
                    adapterId: adapter(saved.target),
                    id: saved.target[2],
                    Anonymous: DISPLAYCONFIG_PATH_TARGET_INFO_0 {
                        modeInfoIdx: target,
                    },
                    outputTechnology: saved.orientation[0],
                    rotation: saved.orientation[1],
                    scaling: saved.orientation[2],
                    refreshRate: rational(saved.timing),
                    scanLineOrdering: saved.orientation[3],
                    targetAvailable: 1,
                    statusFlags: 0,
                },
            });
        }
        Ok((paths, modes))
    }
}

impl RestorePlan {
    fn perform(&self, operation: u32) -> Result<()> {
        ccd::sdk(unsafe {
            match self {
                Self::Supplied(paths, modes) => SetDisplayConfig(
                    paths.len().try_into()?,
                    paths.as_ptr(),
                    modes.len().try_into()?,
                    modes.as_ptr(),
                    SDC_USE_SUPPLIED_DISPLAY_CONFIG | operation,
                ),
                Self::Database => {
                    SetDisplayConfig(0, null(), 0, null(), SDC_USE_DATABASE_CURRENT | operation)
                }
            }
        })
    }
}

fn read_mode(
    modes: &[DISPLAYCONFIG_MODE_INFO],
    index: u32,
    kind: DISPLAYCONFIG_MODE_INFO_TYPE,
    endpoint: Endpoint,
) -> Result<Option<&DISPLAYCONFIG_MODE_INFO>> {
    if index == u32::MAX {
        return Ok(None);
    }
    let mode = modes
        .get(index as usize)
        .context("CCD mode index is out of range")?;
    ensure!(
        mode.infoType == kind && ccd::identity(mode.adapterId, mode.id) == endpoint,
        "display mode belongs to a different path"
    );
    Ok(Some(mode))
}

fn adapter(endpoint: Endpoint) -> LUID {
    LUID {
        LowPart: endpoint[0],
        HighPart: endpoint[1] as i32,
    }
}

fn mode_record(
    kind: DISPLAYCONFIG_MODE_INFO_TYPE,
    endpoint: Endpoint,
    data: DISPLAYCONFIG_MODE_INFO_0,
) -> DISPLAYCONFIG_MODE_INFO {
    DISPLAYCONFIG_MODE_INFO {
        infoType: kind,
        id: endpoint[2],
        adapterId: adapter(endpoint),
        Anonymous: data,
    }
}

fn rational_parts(value: DISPLAYCONFIG_RATIONAL) -> [u32; 2] {
    [value.Numerator, value.Denominator]
}

fn rational([numerator, denominator]: [u32; 2]) -> DISPLAYCONFIG_RATIONAL {
    DISPLAYCONFIG_RATIONAL {
        Numerator: numerator,
        Denominator: denominator,
    }
}

impl Signal {
    fn from_native(signal: DISPLAYCONFIG_VIDEO_SIGNAL_INFO) -> Self {
        Self {
            pixel_rate: signal.pixelRate,
            hsync: rational_parts(signal.hSyncFreq),
            vsync: rational_parts(signal.vSyncFreq),
            active_size: [signal.activeSize.cx, signal.activeSize.cy],
            total_size: [signal.totalSize.cx, signal.totalSize.cy],
            standard: unsafe { signal.Anonymous.videoStandard },
            scanline: signal.scanLineOrdering,
        }
    }

    fn native(&self) -> DISPLAYCONFIG_VIDEO_SIGNAL_INFO {
        DISPLAYCONFIG_VIDEO_SIGNAL_INFO {
            pixelRate: self.pixel_rate,
            hSyncFreq: rational(self.hsync),
            vSyncFreq: rational(self.vsync),
            activeSize: DISPLAYCONFIG_2DREGION {
                cx: self.active_size[0],
                cy: self.active_size[1],
            },
            totalSize: DISPLAYCONFIG_2DREGION {
                cx: self.total_size[0],
                cy: self.total_size[1],
            },
            Anonymous: DISPLAYCONFIG_VIDEO_SIGNAL_INFO_0 {
                videoStandard: self.standard,
            },
            scanLineOrdering: self.scanline,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journal_rebuilds_shared_sources_and_fractional_target_timings() {
        let path = |device: &str, target, position| Path {
            device: device.into(),
            interface: device.into(),
            source: [7, 8, 9],
            target: [7, 8, target],
            geometry: Geometry {
                size: [1920, 1080],
                position,
                pixel_format: DISPLAYCONFIG_PIXELFORMAT_32BPP,
            },
            timing: [60_000, 1001],
            orientation: [0, 1, 1, 1],
            signal: Some(Signal {
                pixel_rate: 148_351_648,
                hsync: [67_500, 1],
                vsync: [60_000, 1001],
                active_size: [1920, 1080],
                total_size: [2200, 1125],
                standard: 1,
                scanline: 1,
            }),
            flags: 1,
        };
        let before = Snapshot {
            paths: vec![path("A", 10, [-1920, 100]), path("B", 11, [-1920, 100])],
        };
        let decoded: Snapshot =
            serde_json::from_slice(&serde_json::to_vec(&before).unwrap()).unwrap();
        let (paths, modes) = decoded.native().unwrap();
        assert!(decoded.same_layout(&before));
        assert_eq!(modes.len(), 3);
        assert_eq!(unsafe { paths[0].sourceInfo.Anonymous.modeInfoIdx }, 0);
        assert_eq!(unsafe { paths[1].sourceInfo.Anonymous.modeInfoIdx }, 0);
        let source = unsafe { modes[0].Anonymous.sourceMode };
        assert_eq!([source.position.x, source.position.y], [-1920, 100]);
        for (path, index) in paths.iter().zip(1..=2) {
            assert_eq!(unsafe { path.targetInfo.Anonymous.modeInfoIdx }, index);
            let timing = unsafe {
                modes[index as usize]
                    .Anonymous
                    .targetMode
                    .targetVideoSignalInfo
            };
            assert_eq!(rational_parts(timing.vSyncFreq), [60_000, 1001]);
            assert_eq!(timing.pixelRate, 148_351_648);
        }
        let mut conflicting = decoded;
        conflicting.paths[1].geometry.position[0] += 10;
        assert!(conflicting.native().is_err());
    }
}
