use crate::admin_password;
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use zeroize::Zeroizing;

const PENDING: &str = "piulink_pending_admin_verifier_v1";

pub struct Account {
    pub username: String,
    pub password: Zeroizing<String>,
}

impl Account {
    fn matches(&self, verifier: &Value) -> bool {
        admin_password::matches(verifier, &self.username, &self.password)
    }
}

pub trait Vault {
    fn read(&self) -> Result<Account>;
    fn write(&self, username: &str, password: &str) -> Result<()>;
}

/// The vault selects the effective verifier when the worker stopped between
/// staging and finalizing. An unavailable or unrelated vault fails closed for
/// administration while the separate certificate trust path remains usable.
pub fn recover(
    mut state: Value,
    vault: Option<&dyn Vault>,
    save: impl FnOnce(&Value) -> Result<()>,
) -> Result<Value> {
    let Some(pending) = state.get(PENDING) else {
        return Ok(state);
    };
    let account = vault
        .context("Managed credential recovery requires the Windows vault")?
        .read()
        .context("Could not read managed credentials")?;

    // An unchanged password can match both salts. Prefer the exact username
    // selected by CredWrite; if both names are identical, the new salt is safe.
    let active = account.matches(&state);
    let staged = account.matches(pending)
        && (!active || pending["username"].as_str() == Some(&account.username));
    if staged {
        let pending = pending.clone();
        admin_password::apply(&mut state, &pending);
    } else {
        ensure!(
            active,
            "Managed credential recovery could not identify the active verifier"
        );
    }
    state
        .as_object_mut()
        .context("Invalid credential profile")?
        .remove(PENDING);
    finalize(&state, save);
    Ok(state)
}

pub fn rotate(
    mut state: Value,
    replacement: &Value,
    username: &str,
    password: &str,
    vault: &dyn Vault,
    mut save: impl FnMut(&Value) -> Result<()>,
) -> Result<()> {
    let account = vault.read().context("Could not read managed credentials")?;
    ensure!(
        account.matches(&state),
        "Windows credential does not match the active profile"
    );
    state[PENDING] = replacement.clone();
    // Once this is durable the vault write is the commit point. Leaving the
    // journal on either failure lets the next request reconcile both stores.
    save(&state).context("Could not prepare managed credentials")?;
    vault
        .write(username, password)
        .context("Could not update managed credentials")?;
    admin_password::apply(&mut state, replacement);
    state
        .as_object_mut()
        .context("Invalid credential profile")?
        .remove(PENDING);
    finalize(&state, save);
    Ok(())
}

fn finalize(state: &Value, save: impl FnOnce(&Value) -> Result<()>) {
    if save(state).is_err() {
        // Windows can deny replacement while another process holds the file.
        // The already durable journal is sufficient for safe authentication.
        eprintln!("Managed credential journal cleanup will be retried");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::{Cell, RefCell};

    struct Store {
        account: RefCell<(String, String)>,
        fail_write: bool,
    }

    impl Vault for Store {
        fn read(&self) -> Result<Account> {
            let account = self.account.borrow();
            Ok(Account {
                username: account.0.clone(),
                password: Zeroizing::new(account.1.clone()),
            })
        }

        fn write(&self, username: &str, password: &str) -> Result<()> {
            ensure!(!self.fail_write, "Fixture vault write failed");
            *self.account.borrow_mut() = (username.into(), password.into());
            Ok(())
        }
    }

    #[test]
    fn each_failure_boundary_preserves_the_committed_verifier_and_pairings() {
        for (failed_save, fail_vault, changed) in [
            (1, false, false),
            (0, true, false),
            (2, false, true),
            (0, false, true),
        ] {
            let mut state =
                json!({"root":{"uniqueid":"kept", "named_devices":["fixture certificate"]}});
            admin_password::apply(
                &mut state,
                &admin_password::verifier("qa", "Old", "old-salt"),
            );
            let initial = state.clone();
            let disk = RefCell::new(state.clone());
            let vault = Store {
                account: RefCell::new(("qa".into(), "Old".into())),
                fail_write: fail_vault,
            };
            let calls = Cell::new(0);
            let result = rotate(
                state,
                &admin_password::verifier("next", "New", "new-salt"),
                "next",
                "New",
                &vault,
                |value| {
                    calls.set(calls.get() + 1);
                    ensure!(calls.get() != failed_save, "Fixture state write failed");
                    *disk.borrow_mut() = value.clone();
                    Ok(())
                },
            );
            assert_eq!(result.is_ok(), changed);
            let after = disk.borrow().clone();
            if failed_save == 1 {
                assert_eq!(after, initial);
            } else if fail_vault || failed_save == 2 {
                assert!(after.get(PENDING).is_some());
                assert!(recover(after.clone(), None, |_| Ok(())).is_err());
                let unrelated = Store {
                    account: RefCell::new(("other".into(), "Other".into())),
                    fail_write: false,
                };
                assert!(recover(after.clone(), Some(&unrelated), |_| Ok(())).is_err());
            }
            let recovered = recover(after, Some(&vault), |value| {
                *disk.borrow_mut() = value.clone();
                Ok(())
            })
            .unwrap();
            assert_eq!(recovered["root"], initial["root"]);
            assert_eq!(admin_password::matches(&recovered, "next", "New"), changed);
            assert_eq!(admin_password::matches(&recovered, "qa", "Old"), !changed);
            assert!(recovered.get(PENDING).is_none());
            assert_eq!(recovered, *disk.borrow());
        }
    }

    #[test]
    fn unrelated_account_cannot_stage_a_rotation() {
        let state = admin_password::verifier("qa", "Old", "old-salt");
        let vault = Store {
            account: RefCell::new(("other".into(), "Other".into())),
            fail_write: false,
        };
        assert!(rotate(
            state,
            &admin_password::verifier("next", "New", "new-salt"),
            "next",
            "New",
            &vault,
            |_| panic!("must not write")
        )
        .is_err());
        assert_eq!(vault.account.borrow().0, "other");
    }
}
