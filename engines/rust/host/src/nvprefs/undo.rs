use super::drs::Setting;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Deserializer, Serialize};

pub(super) const MAX_BYTES: usize = 1024;

#[derive(Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UndoData {
    #[serde(deserialize_with = "nullable")]
    pub(super) opengl_swapchain: Option<OpenGlUndo>,
}

#[derive(Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OpenGlUndo {
    pub(super) our_value: u32,
    #[serde(deserialize_with = "nullable")]
    pub(super) undo_value: Option<u32>,
}

fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    input: D,
) -> std::result::Result<Option<T>, D::Error> {
    Option::deserialize(input)
}

impl UndoData {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self> {
        ensure!(
            bytes.len() <= MAX_BYTES,
            "NVIDIA undo record exceeds {MAX_BYTES} bytes"
        );
        serde_json::from_slice(bytes).context("invalid NVIDIA undo record")
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum RestorePlan {
    Keep,
    Set(u32),
    Remove,
}

impl OpenGlUndo {
    pub(super) fn plan(&self, current: Option<Setting>) -> RestorePlan {
        if !current.is_some_and(|setting| setting.local && setting.value == self.our_value) {
            return RestorePlan::Keep;
        }
        match self.undo_value {
            Some(value) => RestorePlan::Set(value),
            None => RestorePlan::Remove,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_null_and_object_round_trip() {
        for json in [
            r#"{"opengl_swapchain":null}"#,
            r#"{"opengl_swapchain":{"our_value":1,"undo_value":null}}"#,
            r#"{"opengl_swapchain":{"our_value":1,"undo_value":4294967295}}"#,
        ] {
            let data = UndoData::parse(json.as_bytes()).unwrap();
            assert_eq!(serde_json::to_string(&data).unwrap(), json);
        }
    }

    #[test]
    fn requires_complete_unambiguous_legacy_json() {
        for invalid in [
            r#"[]"#,
            r#"{}"#,
            r#"{"opengl_swapchain":null,"other":1}"#,
            r#"{"opengl_swapchain":{"our_value":1}}"#,
            r#"{"opengl_swapchain":{"our_value":1,"our_value":0,"undo_value":null}}"#,
            r#"{"opengl_swapchain":{"our_value":-1,"undo_value":null}}"#,
            r#"{"opengl_swapchain":{"our_value":4294967296,"undo_value":null}}"#,
        ] {
            assert!(UndoData::parse(invalid.as_bytes()).is_err(), "{invalid}");
        }
        assert!(UndoData::parse(&[b' '; MAX_BYTES + 1]).is_err());
    }

    #[test]
    fn restores_only_the_value_still_owned_by_the_base_profile() {
        let record = OpenGlUndo {
            our_value: 1,
            undo_value: Some(2),
        };
        let ours = Setting {
            value: 1,
            local: true,
        };
        assert_eq!(record.plan(Some(ours)), RestorePlan::Set(2));
        assert_eq!(
            record.plan(Some(Setting {
                local: false,
                ..ours
            })),
            RestorePlan::Keep
        );
        assert_eq!(
            record.plan(Some(Setting { value: 0, ..ours })),
            RestorePlan::Keep
        );
        assert_eq!(record.plan(None), RestorePlan::Keep);
        assert_eq!(
            OpenGlUndo {
                undo_value: None,
                ..record
            }
            .plan(Some(ours)),
            RestorePlan::Remove
        );
    }
}
