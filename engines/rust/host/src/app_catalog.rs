use crate::app_id::application_ids;
use anyhow::{bail, Context, Result};
use serde::de::{IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fmt, fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[path = "app_catalog/changes.rs"]
pub mod changes;
#[path = "app_catalog/artwork.rs"]
mod artwork;
#[path = "app_catalog/cover_upload.rs"]
pub(crate) mod cover_upload;

use artwork::BOX_IMAGE;
const DEFAULT_APPS: &[u8] = include_bytes!("../assets/apps.json");

pub struct Application {
    pub name: String,
    pub id: i32,
    legacy_id: i32,
    previous_rust_id: i32,
    image_path: String,
    pub desktop_only: bool,
    pub plan: LaunchPlan,
}

pub(crate) fn parse_app_id(value: &str) -> Result<i32> {
    // Optimized Sunshine builds can print abs(INT_MIN) using either spelling.
    if value == "2147483648" {
        return Ok(i32::MIN);
    }
    Ok(value.parse()?)
}

pub(crate) fn find_app(apps: &[Application], id: i32) -> Option<&Application> {
    apps.iter()
        .find(|app| app.id == id)
        .or_else(|| apps.iter().find(|app| app.legacy_id == id))
        .or_else(|| apps.iter().find(|app| app.previous_rust_id == id))
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct Preparation {
    #[serde(rename = "do")]
    pub run: String,
    pub undo: String,
}

#[derive(Clone)]
pub struct LaunchPlan {
    pub command: String,
    pub directory: String,
    pub output: String,
    pub prep: Vec<Preparation>,
    pub detached: Vec<String>,
    pub environment: Arc<HashMap<String, String>>,
    pub wait_all: bool,
    pub auto_detach: bool,
    pub exit_timeout: u64,
}

impl LaunchPlan {
    fn from_entry(
        entry: &Value,
        env: &Arc<HashMap<String, String>>,
        global: &[Preparation],
    ) -> Result<Self> {
        let text = |node: &Value, key: &str| -> Result<String> {
            match node.get(key) {
                None => Ok(String::new()),
                Some(v) => expand(
                    v.as_str().context("invalid application command field")?,
                    env,
                ),
            }
        };
        let list = |key: &str| -> Result<&[Value]> {
            match entry.get(key) {
                None => Ok(&[]),
                Some(v) if v.as_str() == Some("") => Ok(&[]),
                Some(v) => v
                    .as_array()
                    .map(Vec::as_slice)
                    .context("invalid application command list"),
            }
        };
        let flag = |key: &str| match &entry[key] {
            Value::Bool(v) => *v,
            Value::String(v) if v == "false" || v == "0" => false,
            Value::Number(v) if v.as_i64() == Some(0) => false,
            _ => true,
        };
        let mut prep = Vec::new();
        let excluded = match &entry["exclude-global-prep-cmd"] {
            Value::Bool(value) => *value,
            Value::Number(value) => value.as_u64() == Some(1),
            Value::String(value) => matches!(value.trim(), "true" | "1"),
            _ => false,
        };
        if !excluded {
            for step in global {
                prep.push(Preparation {
                    run: expand(&step.run, env)?,
                    undo: expand(&step.undo, env)?,
                });
            }
        }
        for step in list("prep-cmd")? {
            prep.push(Preparation {
                run: text(step, "do")?,
                undo: text(step, "undo")?,
            });
        }
        let mut detached = Vec::new();
        for item in list("detached")? {
            detached.push(expand(
                item.as_str().context("invalid detached command")?,
                env,
            )?);
        }
        let timeout = &entry["exit-timeout"];
        let timeout = timeout
            .as_i64()
            .or_else(|| timeout.as_str()?.trim().parse::<i64>().ok())
            .unwrap_or(5);
        Ok(Self {
            command: text(entry, "cmd")?,
            directory: text(entry, "working-dir")?.replace('"', ""),
            output: text(entry, "output")?,
            prep,
            detached,
            environment: env.clone(),
            wait_all: flag("wait-all"),
            auto_detach: flag("auto-detach"),
            exit_timeout: timeout.clamp(0, i32::MAX as i64) as u64,
        })
    }
}

pub struct Catalog {
    path: PathBuf,
    engine: PathBuf,
    global: Vec<Preparation>,
    pub stream_audio: bool,
    pub fec_percentage: u32,
    pub ping_timeout: std::time::Duration,
    pub upnp: bool,
    pub nvidia_high_power: bool,
    pub nvidia_global_dxgi: bool,
    pub locale: String,
    pub sinks: crate::engine_config::AudioSinks,
    pub input: crate::input::Settings,
    pub video: crate::engine_config::VideoSettings,
    cached: Mutex<(Vec<u8>, Arc<Vec<Application>>)>,
}

fn global_preparation(config: &str) -> Result<Vec<Preparation>> {
    match crate::engine_config::option(config, "global_prep_cmd") {
        Some(data) => serde_json::from_str(&data).context("invalid global_prep_cmd"),
        None => Ok(Vec::new()),
    }
}

impl Catalog {
    pub fn open(profile: &Path, engine: PathBuf, installed: bool) -> Result<Self> {
        let path = profile.join("apps.json");
        let config = profile.join("sunshine.conf");
        let legacy = engine.join("config/sunshine.conf");
        if installed && !config.try_exists()? && legacy.try_exists()? {
            let mut file = tempfile::NamedTempFile::new_in(profile)?;
            std::io::copy(&mut fs::File::open(legacy)?, &mut file)?;
            file.as_file().sync_all()?;
            file.persist_noclobber(&config)?;
        }
        let settings = read_settings(&config)?;
        if !path.try_exists()? {
            let legacy = engine.join("config/apps.json");
            let data = if installed && legacy.try_exists()? {
                fs::read(legacy)?
            } else {
                DEFAULT_APPS.to_vec()
            };
            let mut file = tempfile::NamedTempFile::new_in(profile)?;
            file.write_all(&data)?;
            file.as_file().sync_all()?;
            file.persist_noclobber(&path)?;
        }
        Ok(Self {
            path,
            engine,
            global: global_preparation(&settings)?,
            sinks: crate::engine_config::AudioSinks::read(&settings),
            input: crate::input::Settings::read(&settings),
            stream_audio: crate::engine_config::stream_audio(&settings),
            fec_percentage: crate::engine_config::fec_percentage(&settings),
            ping_timeout: crate::engine_config::ping_timeout(&settings),
            upnp: crate::engine_config::upnp_enabled(&settings),
            nvidia_high_power: crate::engine_config::enabled(&settings, "nvenc_latency_over_power"),
            nvidia_global_dxgi: crate::engine_config::enabled(&settings, "nvenc_opengl_vulkan_on_dxgi"),
            locale: crate::engine_config::locale(&settings),
            video: crate::engine_config::VideoSettings::read(&settings),
            cached: Mutex::default(),
        })
    }

    pub fn configuration(&self) -> Result<Value> {
        let data = read_settings(&self.path.with_file_name("sunshine.conf"))?;
        let mut response = serde_json::to_value(crate::engine_config::options(&data))?;
        response["status"] = json!(true);
        response["platform"] = json!("windows");
        response["version"] = json!(env!("CARGO_PKG_VERSION"));
        Ok(response)
    }

    pub fn configured_bind(&self) -> Result<crate::listener::Bind> {
        crate::listener::Bind::configured(&read_settings(&self.path.with_file_name("sunshine.conf"))?)
    }

    pub fn save_configuration(&self, data: &Value) -> Result<()> {
        let settings = crate::engine_config::serialize(data)?;
        global_preparation(&settings)?;
        crate::listener::Bind::configured(&settings)?;
        let video = crate::engine_config::VideoSettings::read(&settings);
        if !matches!(video.capture.as_deref(), None | Some("wgc" | "ddx")) {
            bail!("unsupported Windows capture method");
        }
        let profile = self.path.parent().context("missing configuration profile")?;
        let mut file = tempfile::NamedTempFile::new_in(profile)?;
        file.write_all(settings.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(profile.join("sunshine.conf"))?;
        Ok(())
    }

    pub fn management(&self) -> Result<Value> {
        normalise_settings(serde_json::from_slice(&fs::read(&self.path)?)?)
    }

    pub fn change(&self, change: changes::Change) -> Result<()> {
        let mut cached = self.cached.lock().unwrap();
        let updated = change.apply(&fs::read(&self.path)?)?;
        let profile = self.path.parent().context("missing application profile")?;
        let apps = parse(&updated, profile, &self.engine, &self.global)?;
        let mut file = tempfile::NamedTempFile::new_in(profile)?;
        file.write_all(&updated)?;
        file.as_file().sync_all()?;
        file.persist(&self.path)?;
        *cached = (updated, Arc::new(apps));
        Ok(())
    }

    pub fn applications(&self) -> Arc<Vec<Application>> {
        let mut cached = self.cached.lock().unwrap();
        let data = match fs::read(&self.path) {
            Ok(data) => data,
            Err(_) => return cached.1.clone(),
        };
        if data != cached.0 {
            if let Ok(apps) = parse(
                &data,
                self.path.parent().unwrap(),
                &self.engine,
                &self.global,
            ) {
                cached.1 = Arc::new(apps);
            }
            cached.0 = data;
        }
        cached.1.clone()
    }

    pub fn artwork(&self, id: Option<i32>) -> Arc<[u8]> {
        let profile = self.path.parent().unwrap();
        let apps = self.applications();
        id.and_then(|id| find_app(&apps, id))
            .and_then(|app| artwork::image(&app.image_path, profile, &self.engine))
            .map(|(bytes, _)| bytes)
            .unwrap_or_else(|| BOX_IMAGE.into())
    }

    pub fn cover(&self, index: &str) -> Result<Option<Arc<[u8]>>> {
        let profile = self.path.parent().context("missing application profile")?;
        artwork::cover(&fs::read(&self.path)?, index, profile, &self.engine)
    }

    pub fn upload_cover(&self, data: &Value) -> Result<PathBuf> {
        let profile = self.path.parent().context("missing application profile")?;
        cover_upload::upload(profile, data)
    }
}

fn read_settings(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(settings) => Ok(settings),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(error.into()),
    }
}

fn normalise_settings(mut document: Value) -> Result<Value> {
    let root = document
        .as_object_mut()
        .context("invalid application configuration")?;
    let apps = root.entry("apps").or_insert(Value::Null);
    if let Some(items) = apps.as_array_mut() {
        for app in items {
            for key in [
                "exclude-global-prep-cmd",
                "elevated",
                "auto-detach",
                "wait-all",
            ] {
                if let Some(value) = app[key].as_str() {
                    app[key] = json!(value == "true");
                }
            }
            if let Some(value) = app["exit-timeout"].as_str() {
                // std::stoi consumes a signed decimal prefix and rejects 32-bit overflow.
                let start = value.trim_start_matches(|c: char| c.is_ascii_whitespace());
                let digits = start.strip_prefix(['-', '+']).unwrap_or(start);
                let count = digits.bytes().take_while(u8::is_ascii_digit).count();
                if count == 0 {
                    bail!("invalid exit-timeout");
                }
                let end = start.len() - digits.len() + count;
                app["exit-timeout"] = json!(start[..end]
                    .parse::<i32>()
                    .context("exit-timeout exceeds 32-bit range")?);
            }
            if let Some(commands) = app.get_mut("prep-cmd").and_then(Value::as_array_mut) {
                for cmd in commands {
                    if let Some(value) = cmd["elevated"].as_str() {
                        cmd["elevated"] = json!(value == "true");
                    }
                }
            }
        }
    }
    Ok(document)
}

#[derive(Deserialize)]
struct Document {
    #[serde(deserialize_with = "ordered_env")]
    env: Vec<(String, String)>,
    apps: Vec<Value>,
}

// Each assignment can reference earlier entries, even if their keys sort later.
fn ordered_env<'de, D: Deserializer<'de>>(
    d: D,
) -> std::result::Result<Vec<(String, String)>, D::Error> {
    struct Env;
    impl<'de> Visitor<'de> for Env {
        type Value = Vec<(String, String)>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("application environment")
        }
        fn visit_map<M: MapAccess<'de>>(
            self,
            mut map: M,
        ) -> std::result::Result<Self::Value, M::Error> {
            let mut vars = Vec::new();
            while let Some(pair) = map.next_entry()? {
                vars.push(pair);
            }
            Ok(vars)
        }
        fn visit_str<E: serde::de::Error>(self, s: &str) -> std::result::Result<Self::Value, E> {
            if s.is_empty() {
                Ok(Vec::new())
            } else {
                Err(E::custom("invalid application environment"))
            }
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> std::result::Result<Self::Value, A::Error> {
            if sequence.next_element::<IgnoredAny>()?.is_some() {
                return Err(serde::de::Error::custom("application environment requires named variables"));
            }
            Ok(Vec::new())
        }
    }
    d.deserialize_any(Env)
}

fn expand(value: &str, env: &HashMap<String, String>) -> Result<String> {
    let mut out = String::new();
    let mut rest = value;
    while let Some((before, tail)) = rest.split_once('$') {
        out.push_str(before);
        if let Some(after) = tail.strip_prefix('$') {
            out.push('$');
            rest = after;
        } else if let Some(var) = tail.strip_prefix('(') {
            let mut depth = 1;
            let end = var
                .char_indices()
                .find_map(|(idx, c)| {
                    match c {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => (),
                    }
                    (depth == 0).then_some(idx)
                })
                .context("unterminated application environment variable")?;
            if let Some(v) = env.get(&var[..end].to_uppercase()) {
                out.push_str(v);
            }
            rest = &var[end + 1..];
        } else {
            out.push('$');
            rest = tail;
        }
    }
    out.push_str(rest);
    Ok(out)
}

fn select_catalog_id(used: &mut HashSet<i32>, [primary, alternate]: [i32; 2]) -> (i32, bool) {
    let id = if used.contains(&primary) { alternate } else { primary };
    (id, used.insert(id))
}

fn parse(
    data: &[u8],
    profile: &Path,
    engine: &Path,
    global: &[Preparation],
) -> Result<Vec<Application>> {
    let document: Document = serde_json::from_slice(data)?;
    let mut env: HashMap<_, _> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.to_str()?.to_uppercase(), v.into_string().ok()?)))
        .collect();
    for (key, value) in document.env {
        env.insert(key.to_uppercase(), expand(&value, &env)?);
    }
    let mut ids = HashSet::new();
    let mut previous_rust_ids = HashSet::new();
    let mut conflicts = Vec::new();
    let env = Arc::new(env);
    let mut apps = Vec::new();
    for (index, entry) in document.apps.iter().enumerate() {
        let name = expand(
            entry["name"].as_str().context("missing application name")?,
            &env,
        )?;
        let path = expand(entry["image-path"].as_str().unwrap_or(""), &env)?;
        let image = artwork::image(&path, profile, engine);
        let mut input = name.as_bytes().to_vec();
        if let Some((bytes, true)) = &image {
            input.extend(hex::encode(Sha256::digest(bytes)).bytes());
        }
        let suffix = i32::try_from(index)?;
        let candidates = application_ids(&input, suffix);
        let older = if let Some((bytes, false)) = &image {
            // Earlier Rust versions included the validated default box in their ID.
            let mut with_default = input.clone();
            with_default.extend(hex::encode(Sha256::digest(bytes)).bytes());
            application_ids(&with_default, suffix)
        } else {
            candidates
        };
        let (previous_rust_id, _) = select_catalog_id(&mut previous_rust_ids, older);
        let (id, first) = select_catalog_id(&mut ids, candidates);
        if !first || id <= 0 {
            conflicts.push((index, input));
        }
        let plan = LaunchPlan::from_entry(entry, &env, global)?;
        let desktop_only =
            plan.command.is_empty() && plan.prep.is_empty() && plan.detached.is_empty();
        apps.push(Application {
            name,
            id,
            legacy_id: id,
            previous_rust_id,
            image_path: path,
            desktop_only,
            plan,
        });
    }
    // Preserve every representable original ID, including IDs of later entries,
    // before assigning positive IDs to unlaunchable or ambiguous applications.
    for (index, input) in conflicts {
        let mut suffix = i32::try_from(index)?;
        loop {
            let candidate = application_ids(&input, suffix)[1];
            if candidate > 0 && !previous_rust_ids.contains(&candidate) && ids.insert(candidate) {
                apps[index].id = candidate;
                break;
            }
            suffix = suffix.checked_add(1).context("application ID space exhausted")?;
        }
    }
    Ok(apps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishes_positive_unique_ids_and_preserves_legacy_lookups() {
        let root = tempfile::tempdir().unwrap();
        let names = ["App-94-^@.g", "App-10-1[dV", "App-94-^@.g0", "Game", "Game4", "Game6", "Game"];
        let document = json!({"env": {}, "apps": names.map(|name| json!({"name":name}))});
        let data = document.to_string();
        let load = || parse(data.as_bytes(), root.path(), root.path(), &[]).unwrap();
        let apps = load();
        assert_eq!(apps[0].legacy_id, 0);
        assert_eq!(apps[1].legacy_id, i32::MIN);
        assert_eq!(find_app(&apps, 0).unwrap().name, names[0]);
        for old in ["-2147483648", "2147483648"] {
            assert_eq!(find_app(&apps, parse_app_id(old).unwrap()).unwrap().name, names[1]);
        }
        for invalid in ["2147483649", "-2147483649", "not-an-id"] {
            assert!(parse_app_id(invalid).is_err());
        }
        assert_eq!(apps[2].id, application_ids(names[2].as_bytes(), 2)[0]);
        assert_eq!(apps[5].id, apps[6].legacy_id);
        assert_ne!(apps[5].id, apps[6].id);
        assert!(apps.iter().all(|app| app.id > 0));
        assert_eq!(apps.iter().map(|app| app.id).collect::<HashSet<_>>().len(), apps.len());
        let reloaded = load();
        for (i, app) in apps.iter().enumerate() {
            assert_eq!(find_app(&apps, app.id).unwrap().name, names[i]);
            assert_eq!(reloaded[i].id, app.id);
        }
    }

    #[test]
    fn legacy_default_art_spelling_preserves_unindexed_ids_and_nested_overrides() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir(root.join("assets")).unwrap();
        fs::write(root.join("assets/box.png"), BOX_IMAGE).unwrap();
        let catalog = |path: &str| {
            let document = json!({"env": [], "apps": [{"name":"Game", "image-path":path}]});
            parse(document.to_string().as_bytes(), root, root, &[]).unwrap().remove(0).id
        };
        let default = catalog("");
        let explicit = catalog("box.png");
        assert_ne!(default, explicit);
        assert_eq!(catalog("assets/box.png"), default);
        let prior_document = json!({"env": {}, "apps": [{"name":"Game","image-path":"assets/box.png"}]});
        let corrected = parse(prior_document.to_string().as_bytes(), root, root, &[]).unwrap();
        assert_eq!(find_app(&corrected, explicit).unwrap().id, default);
        assert_eq!(catalog("./assets/box.png"), explicit);
        assert_eq!(catalog(r"assets\box.png"), explicit);
        fs::create_dir(root.join("assets/assets")).unwrap();
        fs::write(root.join("assets/assets/box.png"), BOX_IMAGE).unwrap();
        assert_eq!(catalog("assets/box.png"), explicit);
    }

    #[test]
    fn global_preparation_preserves_json_literals_and_uses_first_assignment() {
        let steps = global_preparation(
            r##"arbitrary = [
          "global_prep_cmd = []"
        ]
        global_prep_cmd = [
          # A whole-line comment
          {"do": "run \"#file]\"", "undo": "[clean"} # A trailing comment
        ]
        global_prep_cmd = []
        "##,
        )
        .unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].run, "run \"#file]\"");
        assert_eq!(steps[0].undo, "[clean");
    }

    #[test]
    fn legacy_settings_import_keeps_profile_edits_and_recovers_after_invalid_input() {
        let temp = tempfile::tempdir().unwrap();
        let engine = temp.path().join("engine");
        let profile = temp.path().join("profile");
        fs::create_dir_all(engine.join("config")).unwrap();
        fs::create_dir(&profile).unwrap();
        let legacy = engine.join("config/sunshine.conf");
        fs::write(&legacy, r#"global_prep_cmd = [{"do":"test"}]"#).unwrap();
        let catalog = Catalog::open(&profile, engine.clone(), true).unwrap();
        assert_eq!(catalog.applications()[0].plan.prep[0].run, "test");
        let settings = profile.join("sunshine.conf");
        assert_eq!(fs::read(&legacy).unwrap(), fs::read(&settings).unwrap());
        fs::write(&settings, "global_prep_cmd = [{").unwrap();
        assert!(Catalog::open(&profile, engine.clone(), true).is_err());
        assert_eq!(fs::read(&settings).unwrap(), b"global_prep_cmd = [{");
        fs::write(&settings, "global_prep_cmd = []").unwrap();
        assert!(Catalog::open(&profile, engine, true)
            .unwrap()
            .applications()[0]
            .plan
            .prep
            .is_empty());
    }
}
