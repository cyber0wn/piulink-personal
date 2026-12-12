use super::drs::Setting;

pub(crate) const PREFERRED_PSTATE: u32 = 0x1057_EB71;
pub(crate) const PREFER_MAX: u32 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PowerAction {
    Keep,
    Set,
    Remove,
}

pub(crate) fn preferred_power(enabled: bool, setting: Option<Setting>) -> PowerAction {
    let local = setting.filter(|setting| setting.local);
    match (enabled, local.map(|setting| setting.value)) {
        (true, Some(PREFER_MAX)) | (false, None) => PowerAction::Keep,
        (true, _) => PowerAction::Set,
        (false, Some(_)) => PowerAction::Remove,
    }
}
