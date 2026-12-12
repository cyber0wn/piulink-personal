use anyhow::{ensure, Context, Result};
use serde_json::{value::RawValue, Value};
use std::collections::BTreeMap;

pub enum Change {
    Save(Value),
    Delete(usize),
}

fn check_index(index: i64, count: usize) -> Result<usize> {
    ensure!(count != 0, "No applications found");
    ensure!(
        index >= 0 && (index as u64) < count as u64,
        "'index' {index} out of range, max index is {}",
        count - 1
    );
    Ok(index as usize)
}

impl Change {
    pub fn apply(self, catalog: &[u8]) -> Result<Vec<u8>> {
        // Environment assignments may refer to earlier keys. Keep their original order.
        let mut document: BTreeMap<String, Box<RawValue>> = serde_json::from_slice(catalog)?;
        let stored = document.get("apps").context("missing application list")?;
        let mut apps: Vec<Value> = serde_json::from_str(stored.get())?;
        match self {
            Self::Save(mut input) => {
                let entry = input
                    .as_object_mut()
                    .context("expected an application object")?;
                let index = entry
                    .remove("index")
                    .and_then(|index| index.as_i64())
                    .context("invalid application 'index'")?;
                for key in ["prep-cmd", "detached"] {
                    if entry.get(key).is_some_and(|value| {
                        value.is_null()
                            || value.as_array().is_some_and(Vec::is_empty)
                            || value.as_object().is_some_and(|object| object.is_empty())
                    }) {
                        entry.remove(key);
                    }
                }
                ensure!(input["name"].is_string(), "missing application name");
                if index == -1 {
                    apps.push(input);
                } else {
                    let position = check_index(index, apps.len())?;
                    apps[position] = input;
                }
                ensure!(
                    apps.iter().all(|app| app["name"].is_string()),
                    "missing application name"
                );
                apps.sort_by(|first, second| first["name"].as_str().cmp(&second["name"].as_str()));
            }
            Self::Delete(index) => {
                apps.remove(check_index(i64::try_from(index)?, apps.len())?);
            }
        }
        document.insert("apps".into(), serde_json::value::to_raw_value(&apps)?);
        Ok(serde_json::to_vec_pretty(&document)?)
    }
}
