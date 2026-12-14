//! Device-local 128K rollout. Read live files again under the writer's lock when
//! accepting, so a provider switch or manual edit during the prompt is respected.
use super::puppyrouter::{self, diagnostics};
use crate::app_config::AppType;
use crate::codex_config;
use crate::error::AppError;
use crate::live::engine::{digest, LiveFile};
use crate::live::patch::{Guarded, WholeFile};
use crate::mode::operation::{AppWrite, FileChange};
use crate::mode::state::{op, Contract, PendingTarget};
use crate::settings::{
    context_window_upgrade, set_context_window_upgrade, ContextWindowUpgrade as Status,
};
use crate::store::AppState;
use serde_json::{json, Value};
use toml_edit::DocumentMut;

const LEGACY_WINDOW: u64 = 128_000;
pub(crate) const DEFAULT_WINDOW: u64 = 512_000;
// Copilot defaults to 128K of input even with a larger window. Reserve the
// same output budget as the other native profiles when no limit is supplied.
pub(super) const COPILOT_PROMPT: u64 = DEFAULT_WINDOW - 16_384;
const NATIVE_APPS: [AppType; 9] = [
    AppType::OpenCode,
    AppType::OpenClaw,
    AppType::Hermes,
    AppType::Pi,
    AppType::Omp,
    AppType::Mcode,
    AppType::Dsh,
    AppType::Kimi,
    AppType::Copilot,
];

pub(crate) fn defaults_enabled() -> bool {
    matches!(
        context_window_upgrade(),
        Some(Status::Applying | Status::Enabled)
    )
}

pub(crate) fn default_window() -> u64 {
    if defaults_enabled() {
        DEFAULT_WINDOW
    } else {
        LEGACY_WINDOW
    }
}

fn version() -> [u32; 3] {
    [
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH"),
    ]
    .map(|part| part.parse().expect("Cargo numeric version component"))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Check,
    Apply,
    Later,
    Decline,
}

static DECISION: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn initialize(state: &AppState) -> Result<(), AppError> {
    initialize_version(state, version())
}

fn initialize_version(state: &AppState, current: [u32; 3]) -> Result<(), AppError> {
    match context_window_upgrade() {
        Some(Status::Applying) => apply(state),
        Some(Status::Offered(v) | Status::Deferred(v)) if current > v => apply(state),
        Some(_) => Ok(()),
        None => {
            if visit(state, false)? {
                set_context_window_upgrade(Status::Pending)
            } else {
                set_context_window_upgrade(Status::Enabled)
            }
        }
    }
}

pub(crate) fn decide(state: &AppState, action: Action) -> Result<bool, AppError> {
    let _guard = DECISION.lock().unwrap_or_else(|e| e.into_inner());
    match context_window_upgrade() {
        Some(Status::Pending | Status::Offered(_)) => {}
        Some(Status::Applying) if matches!(action, Action::Check | Action::Apply) => {
            apply(state)?;
            return Ok(false);
        }
        _ => return Ok(false),
    }
    match action {
        Action::Check => {
            if context_window_upgrade() == Some(Status::Pending) {
                set_context_window_upgrade(Status::Offered(version()))?;
            }
            return Ok(true);
        }
        Action::Apply => apply(state)?,
        Action::Later => set_context_window_upgrade(Status::Deferred(version()))?,
        Action::Decline => set_context_window_upgrade(Status::Declined)?,
    }
    Ok(false)
}

fn apply(state: &AppState) -> Result<(), AppError> {
    set_context_window_upgrade(Status::Applying)?;
    visit(state, true)?;
    set_context_window_upgrade(Status::Enabled)
}

fn replace(field: Option<&mut Value>, old: u64, new: u64) -> bool {
    let Some(value) = field else { return false };
    if value.as_u64() == Some(old) {
        *value = json!(new);
    } else if value.as_str().and_then(|s| s.trim().parse::<u64>().ok()) == Some(old) {
        *value = Value::String(new.to_string());
    } else {
        return false;
    }
    true
}

fn change_toml(text: &str, mut contract: Option<&mut Contract>) -> Option<String> {
    let mut doc = text.parse::<DocumentMut>().ok()?;
    if doc.get("model_context_window")?.as_integer()? != LEGACY_WINDOW as i64 {
        return None;
    }
    for (key, old, new) in [
        ("model_context_window", LEGACY_WINDOW, DEFAULT_WINDOW),
        (
            "model_auto_compact_token_limit",
            LEGACY_WINDOW * 9 / 10,
            DEFAULT_WINDOW * 9 / 10,
        ),
    ] {
        if let Some(toml_edit::Value::Integer(value)) =
            doc.get_mut(key).and_then(toml_edit::Item::as_value_mut)
        {
            if *value.value() == old as i64 {
                let decor = value.decor().clone();
                *value = toml_edit::Formatted::new(new as i64);
                *value.decor_mut() = decor;
                // Stack removes the previous route's global override only
                // when it still matches the recorded value.
                if let Some(record) = contract.as_mut().and_then(|c| c.exclusive.get_mut(key)) {
                    if record
                        .as_str()
                        .is_some_and(|s| s.replace('_', "") == old.to_string())
                    {
                        *record = Value::String(new.to_string());
                    }
                }
            }
        }
    }
    Some(doc.to_string())
}

fn change_catalog(catalog: &mut Value, live: bool) -> bool {
    let mut changed = false;
    for model in catalog
        .get_mut("models")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if live {
            if replace(
                model.get_mut("context_window"),
                LEGACY_WINDOW,
                DEFAULT_WINDOW,
            ) {
                replace(
                    model.get_mut("max_context_window"),
                    LEGACY_WINDOW,
                    DEFAULT_WINDOW,
                );
                replace(
                    model.get_mut("auto_compact_token_limit"),
                    LEGACY_WINDOW * 9 / 10,
                    DEFAULT_WINDOW * 9 / 10,
                );
                changed = true;
            }
        } else {
            for key in ["contextWindow", "context_window"] {
                changed |= replace(model.get_mut(key), LEGACY_WINDOW, DEFAULT_WINDOW);
            }
        }
    }
    changed
}

pub(super) fn change_native(app: &AppType, settings: &mut Value) -> bool {
    let path = match app {
        AppType::OpenCode | AppType::Mcode | AppType::Dsh => "/limit/context",
        AppType::OpenClaw | AppType::Pi | AppType::Omp => "/contextWindow",
        AppType::Hermes => "/context_length",
        AppType::Kimi => "/max_context_size",
        AppType::Copilot => "/maxContextWindowTokens",
        _ => return false,
    };
    let mut changed = false;
    let mut update = |model: &mut Value| {
        if model
            .get("baseUrl")
            .and_then(Value::as_str)
            .is_some_and(|url| !puppyrouter::official_endpoint(url))
        {
            return;
        }
        if replace(model.pointer_mut(path), LEGACY_WINDOW, DEFAULT_WINDOW) {
            changed = true;
            if *app == AppType::Copilot
                && model.get("maxOutputTokens").is_none()
                && model.get("maxPromptTokens").is_none()
            {
                model["maxPromptTokens"] = json!(COPILOT_PROMPT);
            }
        }
    };
    for key in ["models", "modelOverrides"] {
        match settings.get_mut(key) {
            Some(Value::Object(models)) => models.values_mut().for_each(&mut update),
            Some(Value::Array(models)) => models.iter_mut().for_each(&mut update),
            _ => {}
        }
    }
    changed
}

fn visit(state: &AppState, write: bool) -> Result<bool, AppError> {
    let mut found = visit_codex(state, write)?;
    for app in NATIVE_APPS {
        if !write && found {
            return Ok(true);
        }
        let _guard =
            futures::executor::block_on(state.proxy_service.lock_switch_for_app(app.as_str()));
        let Some(mut row) = state
            .db
            .get_provider_by_id(puppyrouter::provider_id(&app), &app)?
            .filter(|p| puppyrouter::owns(&app, p))
        else {
            continue;
        };
        let (endpoint, key) = row.resolve_usage_credentials(&app);
        if !puppyrouter::official_endpoint(&endpoint) {
            continue;
        }
        // Inactive empty seed rows are handled on first key activation.
        if key.trim().is_empty() {
            continue;
        }
        let saved_changed = change_native(&app, &mut row.settings_config);
        if !write && saved_changed {
            return Ok(true);
        }
        let mut native = row.clone();
        let config = if app == AppType::Dsh {
            let copies = crate::dsh_config::provider_copies_for_diagnostics(&row.id)?;
            if copies.iter().all(Option::is_some) {
                copies.into_iter().next().flatten()
            } else {
                None
            }
        } else {
            diagnostics::native_entry(&app, &mut native)?
        };
        if let Some(mut config) = config {
            // DSH synthesizes options.headers = {} when the profile omits headers.
            // Keep the native representation intact on the round trip.
            if app == AppType::Dsh && config.get("headers").is_none() {
                if let Some(options) = config.get_mut("options").and_then(Value::as_object_mut) {
                    options.remove("headers");
                }
            }
            native.settings_config = config;
            let (url, native_key) = native.resolve_usage_credentials(&app);
            if puppyrouter::official_endpoint(&url)
                && puppyrouter::api_keys_match(&url, &native_key, &endpoint, &key)
                && change_native(&app, &mut native.settings_config)
            {
                found = true;
                if write {
                    diagnostics::write_existing_client(state, &app, &native)?;
                }
            }
        }
        if saved_changed {
            found = true;
            if write {
                state
                    .db
                    .update_provider_settings_config(&app, &row.id, &row.settings_config)?;
            }
        }
    }
    Ok(found)
}

fn visit_codex(state: &AppState, write: bool) -> Result<bool, AppError> {
    let app = AppType::Codex;
    let _guard = crate::mode::controller::lock_settled_blocking(state, &app)?;
    let mut found = false;
    for mut row in state.db.get_provider_rows(&app)?.readable.into_values() {
        // Old cloud refreshes saved IDs only. Check what the previous catalog
        // writer would have emitted for those rows, even if another app is active.
        if !write && !found && row.settings_config.get("modelCatalog").is_some() {
            let text = row.settings_config["config"].as_str().unwrap_or_default();
            let profile = crate::proxy::providers::resolve_codex_catalog_tool_profile(&row);
            let plan = codex_config::plan_codex_model_catalog(&row.settings_config, text, profile)?;
            found = plan
                .catalog
                .is_some_and(|mut catalog| change_catalog(&mut catalog, true));
        }
        let settings = &mut row.settings_config;
        let mut changed = false;
        if let Some(text) = settings
            .get("config")
            .and_then(Value::as_str)
            .and_then(|text| change_toml(text, None))
        {
            settings["config"] = Value::String(text);
            changed = true;
        }
        if let Some(catalog) = settings.get_mut("modelCatalog") {
            changed |= change_catalog(catalog, false);
        }
        if changed {
            found = true;
            if write {
                state
                    .db
                    .update_provider_settings_config(&app, &row.id, settings)?;
            }
        }
    }

    // Only touch the top-level window and our own active catalog. Use the same
    // guarded file transaction as switching; never regenerate credentials here.
    let writer = AppWrite::begin(&state.db, app.as_str())?;
    let config = codex_config::read_codex_config_text()?;
    let mut files = Vec::new();
    let mut mode = crate::mode::state::mode_state(&writer.store, app.as_str())?;
    let contract = mode.contract.as_mut().filter(|_| mode.attached);
    if let Some(text) = change_toml(&config, contract) {
        files.push((
            codex_config::get_codex_config_path(),
            Guarded {
                expected_pre: digest(Some(config.as_bytes())),
                then: WholeFile::Write(text.into_bytes()),
            },
        ));
    }
    if let Some(path) =
        codex_config::resolve_cc_switch_catalog_path(&config, &codex_config::get_codex_config_dir())
            .filter(|path| path.is_file())
    {
        let raw = codex_config::read_codex_model_catalog_text(&path)?;
        let mut catalog: Value = serde_json::from_str(&raw)
            .map_err(|_| AppError::Config("Invalid Codex catalog".into()))?;
        if change_catalog(&mut catalog, true) {
            files.push((
                path,
                Guarded {
                    expected_pre: digest(Some(raw.as_bytes())),
                    then: WholeFile::Write(
                        serde_json::to_vec_pretty(&catalog)
                            .map_err(|e| AppError::Config(e.to_string()))?,
                    ),
                },
            ));
        }
    }
    if write && !files.is_empty() {
        let changes = files
            .iter()
            .map(|(path, patch)| FileChange {
                file: LiveFile::private(path),
                patch,
            })
            .collect::<Vec<_>>();
        let mut target = PendingTarget::default();
        if let Some(contract) = mode.contract.as_mut().filter(|_| mode.attached) {
            // The next route write must recalculate the digest of the changed files.
            contract.key.clear();
            target.state = Some(mode);
        }
        writer.run(op::APPLY, &changes, target)?;
    }
    Ok(found || !files.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::Database;
    use crate::services::ProviderService;
    use crate::test_support::TestHome;
    use serial_test::serial;
    use std::{fs, sync::Arc};

    fn fixture() -> (TestHome, AppState) {
        let home = TestHome::new();
        let state = AppState::new(Arc::new(Database::memory().unwrap()));
        ProviderService::ensure_locked_puppyrouter_defaults(&state).unwrap();
        fs::create_dir_all(codex_config::get_codex_config_dir()).unwrap();
        (home, state)
    }

    #[test]
    #[serial]
    fn fresh_install_writes_default_for_official_and_custom_providers() {
        let (_home, state) = fixture();
        initialize(&state).unwrap();
        assert!(!decide(&state, Action::Check).unwrap());
        assert!(defaults_enabled());
        assert!(!codex_config::get_codex_config_path().exists());
        for id in ["codex-official", puppyrouter::provider_id(&AppType::Codex)] {
            let mut row = state
                .db
                .get_provider_by_id(id, &AppType::Codex)
                .unwrap()
                .unwrap();
            if id != "codex-official" {
                row = puppyrouter::with_api_key(&AppType::Codex, &row, "sk-test").unwrap();
            }
            let project = |row: &crate::provider::Provider| {
                super::super::codex_direct::project(row)
                    .unwrap()
                    .catalog_input_text()
            };
            assert!(project(&row).contains("model_context_window = 512000"));
            row.settings_config["contextWindowPerModel"] = json!(true);
            assert!(!project(&row).contains("model_context_window"));
        }
    }

    #[test]
    #[serial]
    fn decline_survives_restart_and_stale_settings() {
        let (_home, state) = fixture();
        let path = codex_config::get_codex_config_path();
        let old = "model_context_window = 128_000\n";
        fs::write(&path, old).unwrap();
        let stale = crate::settings::get_settings();
        initialize(&state).unwrap();
        assert!(decide(&state, Action::Check).unwrap());
        decide(&state, Action::Decline).unwrap();
        crate::settings::update_settings(stale).unwrap();
        crate::settings::reload_settings().unwrap();
        initialize_version(&state, [99, 0, 0]).unwrap();
        assert_eq!(context_window_upgrade(), Some(Status::Declined));
        assert!(!decide(&state, Action::Check).unwrap());
        assert_eq!(fs::read_to_string(path).unwrap(), old);
        assert_eq!(default_window(), LEGACY_WINDOW);
    }

    #[test]
    #[serial]
    fn deferred_upgrade_runs_on_newer_version_once_and_preserves_other_fields() {
        let (_home, state) = fixture();
        let path = codex_config::get_codex_config_path();
        let catalog = codex_config::get_codex_model_catalog_path();
        let old = format!("model_context_window = 128000 # keep\nmodel_auto_compact_token_limit = 115200\nmodel_catalog_json = \"{}\"\n[profiles.work]\nmodel_context_window = 128000\n", codex_config::CC_SWITCH_CODEX_MODEL_CATALOG_FILENAME);
        fs::write(&path, &old).unwrap();
        fs::write(&catalog, json!({"models":[
            {"slug":"a","context_window":128000,"max_context_window":128000,"auto_compact_token_limit":115200,"max_output_tokens":128000},
            {"slug":"b","context_window":272000,"max_context_window":872000}
        ]}).to_string()).unwrap();
        initialize(&state).unwrap();
        assert!(decide(&state, Action::Check).unwrap());
        decide(&state, Action::Later).unwrap();
        initialize(&state).unwrap();
        assert!(!decide(&state, Action::Check).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), old);
        initialize_version(&state, [99, 0, 0]).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("512000 # keep"));
        assert!(text.contains("model_auto_compact_token_limit = 460800"));
        assert!(text.contains("[profiles.work]\nmodel_context_window = 128000"));
        let live: Value = serde_json::from_slice(&fs::read(catalog).unwrap()).unwrap();
        assert_eq!(live["models"][0]["context_window"], 512000);
        assert_eq!(live["models"][0]["max_context_window"], 512000);
        assert_eq!(live["models"][0]["auto_compact_token_limit"], 460800);
        assert_eq!(live["models"][0]["max_output_tokens"], 128000);
        assert_eq!(live["models"][1]["context_window"], 272000);
        fs::write(&path, &old).unwrap();
        initialize_version(&state, [100, 0, 0]).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), old);
    }

    #[test]
    #[serial]
    fn interrupted_write_retries_after_the_catalog_is_repaired() {
        let (_home, state) = fixture();
        let path = codex_config::get_codex_config_path();
        let old = format!(
            "model_context_window = 128000\nmodel_catalog_json = \"{}\"\n",
            codex_config::CC_SWITCH_CODEX_MODEL_CATALOG_FILENAME
        );
        fs::write(&path, &old).unwrap();
        initialize(&state).unwrap();
        assert!(decide(&state, Action::Check).unwrap());
        let catalog = codex_config::get_codex_model_catalog_path();
        fs::write(&catalog, "{").unwrap();
        assert!(decide(&state, Action::Apply).is_err());
        assert_eq!(context_window_upgrade(), Some(Status::Applying));
        assert_eq!(fs::read_to_string(&path).unwrap(), old);
        fs::write(&catalog, r#"{"models":[]}"#).unwrap();
        initialize(&state).unwrap();
        assert_eq!(context_window_upgrade(), Some(Status::Enabled));
        assert!(fs::read_to_string(path).unwrap().contains("512000"));
    }

    #[test]
    #[serial]
    fn explicit_upgrade_rechecks_edits_and_leaves_external_catalog_alone() {
        let (_home, state) = fixture();
        let path = codex_config::get_codex_config_path();
        let external = path.with_file_name("my-models.json");
        let bytes = r#"{"models":[{"context_window":128000}]}"#;
        fs::write(&external, bytes).unwrap();
        fs::write(&path, "model_context_window = 128000\n").unwrap();
        let app = AppType::Codex;
        let id = puppyrouter::provider_id(&app);
        let mut row = state.db.get_provider_by_id(id, &app).unwrap().unwrap();
        row.settings_config["modelCatalog"] = json!({"models":[
            {"model":"a","contextWindow":"128000"},
            {"model":"b","context_window":128000},
            {"model":"c","contextWindow":64000}
        ]});
        state.db.save_provider(&app, &row).unwrap();
        initialize(&state).unwrap();
        let edited = "model_context_window = 256000\nmodel_catalog_json = \"my-models.json\"\n";
        fs::write(&path, edited).unwrap();
        decide(&state, Action::Apply).unwrap();
        assert_eq!(fs::read_to_string(external).unwrap(), bytes);
        assert_eq!(fs::read_to_string(path).unwrap(), edited);
        let row = state.db.get_provider_by_id(id, &app).unwrap().unwrap();
        let models = &row.settings_config["modelCatalog"]["models"];
        assert_eq!(models[0]["contextWindow"], "512000");
        assert_eq!(models[1]["context_window"], 512000);
        assert_eq!(models[2]["contextWindow"], 64000);
    }
}
