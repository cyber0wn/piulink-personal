mod drs;
mod global;
mod global_policy;
mod power;
mod recovery;
mod undo;

use anyhow::Result;
use drs::Drs;
use power::{preferred_power, PowerAction, PREFERRED_PSTATE, PREFER_MAX};

const APPLICATION_PROFILE: &str = "PiuLink Rust Stream";
const STREAM_APPLICATIONS: &[&str] = &["piulink-stream-host.exe", "piulink-dxgi-sdr.exe"];

pub(crate) fn configure_application(high_power: bool) -> Result<()> {
    configure_profile(
        &Drs::open()?,
        APPLICATION_PROFILE,
        STREAM_APPLICATIONS,
        high_power,
    )
}

fn configure_profile(drs: &Drs, name: &str, applications: &[&str], high_power: bool) -> Result<()> {
    let mut changed = false;
    let profile = match drs.find_profile(name)? {
        Some(profile) => profile,
        None => {
            changed = true;
            drs.create_profile(name)?
        }
    };
    for application in applications {
        if !drs.has_application(profile, application)? {
            drs.create_application(profile, application)?;
            changed = true;
        }
    }
    match preferred_power(high_power, drs.setting(profile, PREFERRED_PSTATE)?) {
        PowerAction::Keep => {}
        PowerAction::Set => {
            drs.set_dword(profile, PREFERRED_PSTATE, PREFER_MAX)?;
            changed = true;
        }
        PowerAction::Remove => {
            drs.delete_setting(profile, PREFERRED_PSTATE)?;
            changed = true;
        }
    }
    if changed {
        drs.save()?;
    }
    Ok(())
}

pub(crate) use global::GlobalProfile;
pub(crate) use recovery::restore_legacy_undo;

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{ensure, Context};
    use drs::Setting;

    pub(super) struct TemporaryProfile(pub(super) String);

    impl TemporaryProfile {
        pub(super) fn remove(&self) -> Result<()> {
            let drs = Drs::open()?;
            if let Some(profile) = drs.find_profile(&self.0)? {
                drs.delete_profile(profile)?;
                drs.save()?;
            }
            Ok(())
        }
    }

    impl Drop for TemporaryProfile {
        fn drop(&mut self) {
            if let Err(error) = self.remove() {
                eprintln!("NVIDIA test profile cleanup {}: {error:#}", self.0);
            }
        }
    }

    #[test]
    #[ignore = "writes and removes a disposable profile through the installed NVIDIA driver"]
    fn nvidia_application_profile_survives_reload_and_opt_out() -> Result<()> {
        const GLOBAL_OPENGL: u32 = 0x20D6_90F8;
        let id = uuid::Uuid::new_v4().simple().to_string();
        let name = format!("PiuLink Test {id}");
        let capture = format!("piulink-test-capture-{id}.exe");
        let host = format!("piulink-test-host-{id}.exe");
        let applications = [capture.as_str(), host.as_str()];
        let global_before = {
            let drs = Drs::open()?;
            ensure!(
                drs.find_profile(&name)?.is_none(),
                "test profile name collision"
            );
            drs.setting(drs.base_profile()?, GLOBAL_OPENGL)?
        };
        let guard = TemporaryProfile(name);
        configure_profile(&Drs::open()?, &guard.0, &applications, true)?;
        {
            let drs = Drs::open()?;
            let profile = drs
                .find_profile(&guard.0)?
                .context("no saved test profile")?;
            for application in applications {
                ensure!(
                    drs.has_application(profile, application)?,
                    "missing test executable"
                );
            }
            assert_eq!(
                drs.setting(profile, PREFERRED_PSTATE)?,
                Some(Setting {
                    value: PREFER_MAX,
                    local: true
                })
            );
        }
        configure_profile(&Drs::open()?, &guard.0, &applications, true)?;
        configure_profile(&Drs::open()?, &guard.0, &applications, false)?;
        {
            let drs = Drs::open()?;
            let profile = drs
                .find_profile(&guard.0)?
                .context("no saved test profile")?;
            assert!(!drs
                .setting(profile, PREFERRED_PSTATE)?
                .is_some_and(|setting| setting.local));
        }
        guard.remove()?;
        let drs = Drs::open()?;
        assert!(drs.find_profile(&guard.0)?.is_none());
        assert_eq!(
            drs.setting(drs.base_profile()?, GLOBAL_OPENGL)?,
            global_before
        );
        Ok(())
    }
}
