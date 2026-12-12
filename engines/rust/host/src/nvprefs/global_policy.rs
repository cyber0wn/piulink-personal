use super::{drs::Setting, undo::OpenGlUndo};

pub(super) const PRESENT_PREFER_ENABLED: u32 = 1;

pub(super) fn global_change(enabled: bool, current: Option<Setting>) -> Option<OpenGlUndo> {
    if !enabled || current.is_some_and(|setting| setting.value == PRESENT_PREFER_ENABLED) {
        return None;
    }
    Some(OpenGlUndo {
        our_value: PRESENT_PREFER_ENABLED,
        undo_value: current
            .filter(|setting| setting.local)
            .map(|setting| setting.value),
    })
}
