use super::{active_displays, ccd, display_id, instance_and_edid};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use windows_sys::Win32::Devices::Display::{QDC_ALL_PATHS, QDC_VIRTUAL_MODE_AWARE};

const PATH_ACTIVE: u32 = 1;

struct Target {
    interface: String,
    friendly: String,
    active: bool,
}

fn normalized_name(name: &str) -> String {
    name.trim().to_lowercase()
}

fn is_virtual_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.trim() == "zako hdr" || ["virtual", "vdd", "idd"]
        .iter()
        .any(|tag| name.contains(tag))
}

fn append_detached_virtuals(inventory: &mut Vec<Value>, targets: impl IntoIterator<Item = Target>) {
    // ALL_PATHS may repeat a target for every alternative source. Use the monitor
    // interface as the key and let any active path suppress its detached row.
    let mut unique = BTreeMap::<String, Target>::new();
    for target in targets {
        let key = target.interface.to_ascii_lowercase();
        unique
            .entry(key)
            .and_modify(|existing| existing.active |= target.active)
            .or_insert(target);
    }
    let mut counts = BTreeMap::<String, usize>::new();
    for target in unique.values() {
        *counts.entry(normalized_name(&target.friendly)).or_default() += 1;
    }
    let mut ids: BTreeSet<_> = inventory
        .iter()
        .filter_map(|row| row["device_id"].as_str().map(str::to_ascii_lowercase))
        .collect();

    for target in unique
        .values()
        .filter(|target| !target.active && is_virtual_name(&target.friendly))
    {
        // The existing companion activates an unattached target by exact CCD
        // friendly name. Reject names shared by two distinct available targets.
        if counts.get(&normalized_name(&target.friendly)) != Some(&1) {
            continue;
        }
        let metadata = instance_and_edid(&target.interface);
        let id = display_id(&target.interface, metadata.as_ref());
        if ids.insert(id.to_ascii_lowercase()) {
            // An inactive target has no capture GDI output, resolution or bounds.
            // A possible CCD source name might instead belong to the active desktop.
            inventory.push(json!({"device_id": id, "friendly_name": target.friendly}));
        }
    }
}

pub(crate) fn management_displays() -> Vec<Value> {
    let mut inventory = active_displays();
    if let Ok((paths, _)) = ccd::query(QDC_ALL_PATHS | QDC_VIRTUAL_MODE_AWARE) {
        let targets = paths
            .iter()
            .filter(|path| path.targetInfo.targetAvailable != 0)
            .filter_map(|path| {
                let info = ccd::target_name(path).ok()?;
                let interface = ccd::text(&info.monitorDevicePath);
                let friendly = ccd::text(&info.monitorFriendlyDeviceName).trim().to_owned();
                (!interface.is_empty() && !friendly.is_empty()).then_some(Target {
                    interface,
                    friendly,
                    active: path.flags & PATH_ACTIVE != 0,
                })
            });
        append_detached_virtuals(&mut inventory, targets);
    }
    inventory
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(interface: &str, friendly: &str, active: bool) -> Target {
        Target {
            interface: interface.into(),
            friendly: friendly.into(),
            active,
        }
    }

    #[test]
    fn only_adds_a_unique_available_detached_virtual_target() {
        let active =
            json!({"device_id": "{1}", "display_name": r"\\.\DISPLAY1", "info": {"primary": true}});
        let mut inventory = vec![active.clone()];
        append_detached_virtuals(
            &mut inventory,
            [
                target("qa-detached-vdd", "VDD by MTT", false),
                target("QA-DETACHED-VDD", "VDD by MTT", false),
                target("qa-detached-physical", "Office Monitor", false),
                target("qa-active-vdd", "Already active virtual", false),
                target("qa-active-vdd", "Already active virtual", true),
                target("qa-ambiguous-one", "Ambiguous virtual", false),
                target("qa-ambiguous-two", "ambiguous virtual", false),
            ],
        );
        assert_eq!(
            inventory,
            [
                active,
                json!({"device_id": display_id("qa-detached-vdd", None), "friendly_name": "VDD by MTT"}),
            ]
        );
    }

    #[test]
    fn existing_inventory_identity_wins_over_a_detached_snapshot() {
        let existing =
            json!({"device_id": display_id("qa-display", None), "display_name": r"\\.\DISPLAY1"});
        let mut inventory = vec![existing.clone()];
        append_detached_virtuals(&mut inventory, [target("qa-display", "VDD by MTT", false)]);
        assert_eq!(inventory, [existing]);
    }

    #[test]
    #[ignore = "uses the read-only inventory of the interactive Windows desktop"]
    fn management_inventory_keeps_capture_active_only() {
        let active = active_displays();
        let inventory = management_displays();
        assert!(inventory.starts_with(&active));
        for display in &inventory[active.len()..] {
            assert!(display.get("display_name").is_none());
            assert!(display.get("info").is_none());
            let id = display["device_id"].as_str().unwrap();
            assert!(super::super::configured_output(id).is_none());
            assert!(super::super::display_name(id).unwrap().is_none());
            println!(
                "Read available detached target {}",
                display["friendly_name"]
            );
        }
        assert_eq!(active, active_displays());
    }
}
