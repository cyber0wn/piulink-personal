use super::{ccd, path_selection};
use anyhow::{ensure, Context, Result};
use std::{collections::BTreeSet, ptr::null};
use windows_sys::Win32::Devices::Display::*;

// DISPLAYCONFIG_PATH_ACTIVE from wingdi.h.
const PATH_ACTIVE: u32 = 1;

pub(super) fn build(groups: &[Vec<&str>]) -> Result<Vec<DISPLAYCONFIG_PATH_INFO>> {
    let mut seen = BTreeSet::new();
    ensure!(
        !groups.is_empty()
            && groups.iter().all(|group| {
                (1..=2).contains(&group.len())
                    && group.iter().all(|device| !device.is_empty() && seen.insert(*device))
            }),
        "the display topology must contain one or two distinct devices in each group"
    );
    let (paths, _) = ccd::query(QDC_ALL_PATHS | QDC_VIRTUAL_MODE_AWARE)?;
    let available = available_paths(paths);
    let candidates = candidates(&available);
    path_selection::select(groups, &candidates)?
        .into_iter()
        .map(|choice| {
            let (mut path, _, _) = available.get(choice.index).context("CCD path index changed")?;
            let (source, target) = choice.mode_words();
            path.sourceInfo.Anonymous.modeInfoIdx = source;
            path.targetInfo.Anonymous.modeInfoIdx = target;
            path.flags |= PATH_ACTIVE;
            Ok(path)
        })
        .collect()
}

type AvailablePath = (DISPLAYCONFIG_PATH_INFO, String, String);

fn available_paths(paths: Vec<DISPLAYCONFIG_PATH_INFO>) -> Vec<AvailablePath> {
    paths
        .into_iter()
        .filter(|path| path.targetInfo.targetAvailable == 1)
        .filter_map(|path| {
            let interface = ccd::monitor_path(&path).ok().filter(|name| !name.is_empty())?;
            ccd::source_name(&path).ok().filter(|name| !name.is_empty())?;
            let metadata = super::instance_and_edid(&interface);
            let id = super::display_id(&interface, metadata.as_ref());
            Some((path, id, interface))
        })
        .collect()
}

fn candidates(available: &[AvailablePath]) -> Vec<path_selection::Candidate<'_>> {
    available
        .iter()
        .enumerate()
        .map(|(index, (path, id, interface))| path_selection::Candidate {
            device: id,
            interface,
            adapter: [
                path.sourceInfo.adapterId.LowPart,
                path.sourceInfo.adapterId.HighPart as u32,
            ],
            source: path.sourceInfo.id,
            active: path.flags & PATH_ACTIVE != 0,
            index,
        })
        .collect()
}

pub(crate) fn encoder_probing_allowed() -> bool {
    let Ok((paths, modes)) = ccd::query(QDC_ALL_PATHS | QDC_VIRTUAL_MODE_AWARE) else {
        return true;
    };
    let available = available_paths(paths);
    path_selection::allow_encoder_probing(&candidates(&available), |index| {
        let word = unsafe { available[index].0.sourceInfo.Anonymous.modeInfoIdx };
        path_selection::source_mode_available(word, |source| {
            modes.get(source).is_some_and(|mode| mode.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE)
        })
    })
}

pub(super) const DATABASE: u32 =
    SDC_TOPOLOGY_SUPPLIED | SDC_ALLOW_PATH_ORDER_CHANGES | SDC_VIRTUAL_MODE_AWARE;
pub(super) const SUPPLIED: u32 =
    SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES | SDC_VIRTUAL_MODE_AWARE;

pub(super) fn set_status(paths: &[DISPLAYCONFIG_PATH_INFO], flags: u32) -> Result<i32> {
    let count = u32::try_from(paths.len())?;
    Ok(unsafe { SetDisplayConfig(count, paths.as_ptr(), 0, null(), flags) })
}

#[test]
#[ignore = "reads the interactive Windows desktop; does not probe any GPU"]
fn windows_allows_probing_for_an_active_desktop() {
    let active = super::active_displays();
    assert!(!active.is_empty(), "this read-only check requires a connected display");
    let started = std::time::Instant::now();
    let (paths, _) = ccd::query(QDC_ALL_PATHS | QDC_VIRTUAL_MODE_AWARE).unwrap();
    let available = available_paths(paths);
    assert!(available.iter().any(|(path, _, _)| path.flags & PATH_ACTIVE != 0));
    assert!(encoder_probing_allowed());
    println!("Read {} active display(s), {} eligible CCD paths and the probe gate in {:?}",
        active.len(), available.len(), started.elapsed());
}

#[test]
#[ignore = "requires the interactive Windows display desktop; validates only"]
fn windows_validates_selected_topology_paths_without_writing() {
    let before = super::active_displays();
    let mut positions = Vec::new();
    let mut groups = Vec::<Vec<&str>>::new();
    for display in &before {
        let id = display["device_id"].as_str().unwrap();
        let origin = &display["info"]["origin_point"];
        let pos = (origin["x"].as_i64().unwrap(), origin["y"].as_i64().unwrap());
        if let Some(index) = positions.iter().position(|position| *position == pos) {
            groups[index].push(id);
        } else {
            positions.push(pos);
            groups.push(vec![id]);
        }
    }
    let paths = build(&groups).unwrap();
    for path in &paths {
        println!(
            "Selected path flags {:#x}; union words {:08x} {:08x}",
            path.flags,
            unsafe { path.sourceInfo.Anonymous.modeInfoIdx },
            unsafe { path.targetInfo.Anonymous.modeInfoIdx },
        );
    }
    let supplied = set_status(&paths, SDC_VALIDATE | SUPPLIED).unwrap();
    let database = set_status(&paths, SDC_VALIDATE | DATABASE).unwrap();
    println!("CCD validation returned supplied={supplied}, database={database}");
    assert_eq!(paths.len(), before.len());
    assert!(build(&[vec!["{00000000-0000-0000-0000-000000000000}"]]).is_err());
    assert_eq!(before, super::active_displays());
    assert!(database == 0 || supplied == 0);
    println!("Windows validated {} selected paths in {} active groups", paths.len(), groups.len());
}
