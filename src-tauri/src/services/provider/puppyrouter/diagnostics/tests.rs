use super::*;
use crate::database::Database;
use crate::mode::controller;
use crate::services::provider::puppyrouter;
use crate::test_support::{EnvVars, TestHome};
use serde_json::json;
use std::{fs, sync::Arc};

const KEY: &str = "sk-puppy-diagnosis-fixture";
const ISSUED_KEY_FIXTURE: &str = "0123456789abcdef0123456789abcdef0123456789abcdef";

struct Fixture {
    state: AppState,
    _env: EnvVars,
    _home: TestHome,
}

impl Fixture {
    async fn new() -> Self {
        let home = TestHome::new();
        let env = EnvVars::new()
            .set("HOME", home.path())
            .set("USERPROFILE", home.path())
            .set("LOCALAPPDATA", home.path().join("AppData/Local"))
            .set("XDG_CONFIG_HOME", home.path().join(".config"))
            .set("DSH_HOME", home.path().join(".dsh"))
            .set("WORKBUDDY_CONFIG_DIR", home.path().join(".workbuddy"));
        let db = Arc::new(Database::memory().unwrap());
        let mut proxy = db.get_global_proxy_config().await.unwrap();
        proxy.listen_address = "127.0.0.1".into();
        proxy.listen_port = 0;
        db.update_global_proxy_config(proxy).await.unwrap();
        let state = AppState::new(db);
        ProviderService::ensure_locked_puppyrouter_defaults(&state).unwrap();
        Self {
            state,
            _env: env,
            _home: home,
        }
    }
    fn stage(&self, app: &AppType) -> Provider {
        let id = provider_id(app);
        let row = self.state.db.get_provider_by_id(id, app).unwrap().unwrap();
        let saved = puppyrouter::with_api_key(app, &row, KEY).unwrap();
        ProviderService::update(&self.state, app.clone(), None, saved.clone()).unwrap();
        saved
    }
    fn enable(&self, app: &AppType) {
        ProviderService::switch(&self.state, app.clone(), provider_id(app)).unwrap();
    }
    async fn clean(&self, app: &AppType, scope: Scope) {
        let result = inspect(&self.state, app).await;
        assert_eq!((result.scope, result.issues), (scope, vec![]), "{app:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn actual_direct_and_router_writes_pass_then_drift_is_reported() {
    let f = Fixture::new().await;
    for app in AppType::all().filter(|a| a.spec().route_mode) {
        f.stage(&app);
        f.enable(&app);
        f.clean(&app, Scope::Direct).await;
        controller::enter_with_route(&f.state, &app, false, Some(provider_id(&app)))
            .await
            .unwrap();
        f.clean(&app, Scope::Proxy).await;
        let mut stale_direct = Report::new(Scope::Direct);
        let live = read_selected_client(&app).unwrap();
        effective::direct(&f.state, &app, None, &live, &mut stale_direct)
            .await
            .unwrap();
        assert_eq!(
            stale_direct.effective,
            Some(effective::Source::Proxy),
            "{app:?}"
        );
        if app == AppType::Claude {
            let store = DeviceStore::for_device();
            device::update(&store, |s| {
                s.apps.get_mut(app.as_str()).unwrap().proxy_route = None
            })
            .unwrap();
            f.clean(&app, Scope::Proxy).await;
            device::update(&store, |s| {
                s.apps.get_mut(app.as_str()).unwrap().attached = false
            })
            .unwrap();
            assert_eq!(inspect(&f.state, &app).await.issues, [Issue::ProxyDetached]);
            device::update(&store, |s| {
                let record = s.apps.get_mut(app.as_str()).unwrap();
                record.attached = true;
                record.proxy_route = Some(provider_id(&app).into());
            })
            .unwrap();
        }
        match app {
            AppType::Agy => fs::write(crate::agy_config::gateway_config_path(), "{}").unwrap(),
            AppType::Claude => fs::write(crate::config::get_claude_settings_path(), "{}").unwrap(),
            AppType::Gemini => fs::write(
                crate::gemini_config::get_gemini_settings_path(),
                r#"{"security":{"auth":{"selectedType":"oauth-personal"}}}"#,
            )
            .unwrap(),
            AppType::Codex => fs::write(
                crate::codex_config::get_codex_config_path(),
                "[model_providers.custom]\nbase_url='https://puppyrouter.com/v1'\n",
            )
            .unwrap(),
            AppType::GrokBuild => {
                fs::write(crate::grok_config::get_grok_config_path(), "").unwrap()
            }
            AppType::ClaudeDesktop => {
                let status = desktop::get_status(&f.state.db, true).unwrap();
                let meta =
                    std::path::Path::new(&status.config_library_path.unwrap()).join("_meta.json");
                let bytes = fs::read(&meta).unwrap();
                let mut doc: Value = serde_json::from_slice(&bytes).unwrap();
                doc["appliedId"] = json!("fixture-other-profile");
                fs::write(&meta, serde_json::to_vec(&doc).unwrap()).unwrap();
                assert_eq!(
                    inspect(&f.state, &app).await.issues,
                    [Issue::DesktopProfile]
                );
                doc["appliedId"] = json!(desktop::PROFILE_ID);
                doc["entries"] = json!([]);
                fs::write(&meta, serde_json::to_vec(&doc).unwrap()).unwrap();
                assert_eq!(
                    inspect(&f.state, &app).await.issues,
                    [Issue::DesktopProfile]
                );
                fs::write(meta, bytes).unwrap();
                fs::write(status.profile_path.unwrap(), "{}").unwrap();
            }
            _ => unreachable!(),
        }
        let drift = inspect(&f.state, &app).await;
        assert!(
            !drift.issues.is_empty(),
            "{app:?} reported healthy after drift"
        );
        let selection = drift.selection.unwrap();
        assert!(!restore_proxy(&f.state, &app, "stale").await.unwrap());
        assert!(!reapply(&f.state, app.clone()).unwrap());
        assert!(
            restore_proxy(&f.state, &app, &selection).await.unwrap(),
            "{app:?}"
        );
        f.clean(&app, Scope::Proxy).await;
        assert!(!restore_proxy(&f.state, &app, &selection).await.unwrap());
        assert_eq!(
            current::mode_state(&app).proxy_route.as_deref(),
            Some(provider_id(&app))
        );
        controller::exit(&f.state, &app).await.unwrap();
        assert!(!restore_proxy(&f.state, &app, &selection).await.unwrap());
        f.clean(&app, Scope::Direct).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn migrated_cloud_keys_do_not_require_rewriting_the_client() {
    let f = Fixture::new().await;
    let raw_key = ISSUED_KEY_FIXTURE;
    let mut clients = vec![
        (AppType::Claude, crate::config::get_claude_settings_path()),
        (AppType::Codex, crate::codex_config::get_codex_config_path()),
        (AppType::Gemini, crate::gemini_config::get_gemini_env_path()),
        (
            AppType::GrokBuild,
            crate::grok_config::get_grok_config_path(),
        ),
        (
            AppType::OpenCode,
            crate::opencode_config::get_opencode_config_path().unwrap(),
        ),
    ];
    if let Some(path) = desktop::get_status(&f.state.db, false)
        .unwrap()
        .profile_path
    {
        clients.push((AppType::ClaudeDesktop, path.into()));
    }
    for (app, path) in clients {
        let id = provider_id(&app);
        let row = f.state.db.get_provider_by_id(id, &app).unwrap().unwrap();
        let legacy = puppyrouter::with_api_key(&app, &row, raw_key).unwrap();
        f.state.db.save_provider(&app, &legacy).unwrap();
        f.enable(&app);
        let before = fs::read(&path).unwrap();
        let scope = if app.spec().additive {
            Scope::Native
        } else {
            Scope::Direct
        };
        f.clean(&app, scope).await;

        // Startup migrates the saved card to sk- form, leaving the enabled client untouched.
        ProviderService::ensure_locked_puppyrouter_defaults(&f.state).unwrap();
        let migrated = f.state.db.get_provider_by_id(id, &app).unwrap().unwrap();
        assert_eq!(
            migrated.resolve_usage_credentials(&app).1,
            format!("sk-{raw_key}")
        );
        f.clean(&app, scope).await;
        assert!(!reapply(&f.state, app.clone()).unwrap());
        assert_eq!(fs::read(&path).unwrap(), before);
        if app == AppType::ClaudeDesktop {
            assert_eq!(
                desktop::get_status(&f.state.db, false)
                    .unwrap()
                    .gateway_token_matches_provider,
                Some(true)
            );
        }
    }
}

#[test]
fn only_an_official_relay_key_can_differ_by_its_prefix() {
    let url = "https://puppyrouter.com/v1";
    let raw = ISSUED_KEY_FIXTURE;
    let prefixed = format!("sk-{raw}");
    let check = |live_url: &str, key: &str, saved_url: &str, saved_key: &str| {
        let mut report = Report::new(Scope::Direct);
        report.credentials(live_url, key, &(saved_url.into(), saved_key.into()));
        report.issues
    };
    assert!(check(
        "https://www.puppyrouter.com/v1/",
        &prefixed,
        "https://www.puppyrouter.com/v1",
        raw
    )
    .is_empty());
    for other in [
        "https://relay.invalid/v1",
        "http://127.0.0.1:1234/v1",
        "http://puppyrouter.com/v1",
    ] {
        assert_eq!(check(other, raw, other, &prefixed), [Issue::KeyMismatch]);
    }
    assert_eq!(
        check(url, raw, "https://relay.invalid/v1", &prefixed),
        [Issue::EndpointMismatch, Issue::KeyMismatch]
    );
    assert_eq!(
        check(url, &raw.replacen('0', "X", 1), url, &prefixed),
        [Issue::KeyMismatch]
    );
    for literal in ["PROXY_MANAGED", "${API_KEY}", "****cdef", &prefixed] {
        assert_eq!(
            check(url, literal, url, &format!("sk-{literal}")),
            [Issue::KeyMismatch]
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn manual_rewrite_restores_the_verified_desktop_key_only_while_direct_and_current() {
    if !desktop::is_supported_platform() {
        return;
    }
    let f = Fixture::new().await;
    let app = AppType::ClaudeDesktop;
    f.stage(&app);
    f.enable(&app);
    let path = desktop::get_status(&f.state.db, false)
        .unwrap()
        .profile_path
        .unwrap();
    let mut profile: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    profile["inferenceGatewayApiKey"] = json!("__sealed__:v1:Zml4dHVyZQ==");
    profile["userPreferenceFixture"] = json!("keep");
    let protected = serde_json::to_vec(&profile).unwrap();
    fs::write(&path, &protected).unwrap();
    assert!(!reapply(&f.state, app.clone()).unwrap());
    for unverified in [(Scope::Native, KEY), (Scope::Direct, "different-key")] {
        assert!(!reapply_checked(&f.state, app.clone(), Some(unverified)).unwrap());
    }
    assert_eq!(fs::read(&path).unwrap(), protected);
    assert!(reapply_checked(&f.state, app.clone(), Some((Scope::Direct, KEY))).unwrap());
    let written: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(written["inferenceGatewayApiKey"], json!(KEY));
    assert_eq!(written["userPreferenceFixture"], json!("keep"));
    controller::enter_with_route(&f.state, &app, false, Some(provider_id(&app)))
        .await
        .unwrap();
    let route = fs::read(&path).unwrap();
    assert!(!reapply_checked(&f.state, app.clone(), Some((Scope::Direct, KEY))).unwrap());
    assert_eq!(fs::read(&path).unwrap(), route);
    controller::exit(&f.state, &app).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn claude_desktop_sealed_gateway_key_is_unverifiable_without_a_rewrite() {
    if !desktop::is_supported_platform() {
        return;
    }
    let f = Fixture::new().await;
    let app = AppType::ClaudeDesktop;
    f.stage(&app);
    f.enable(&app);
    let path = desktop::get_status(&f.state.db, false)
        .unwrap()
        .profile_path
        .unwrap();
    for scope in [Scope::Direct, Scope::Proxy] {
        if scope == Scope::Proxy {
            controller::enter_with_route(&f.state, &app, false, Some(provider_id(&app)))
                .await
                .unwrap();
        }
        let original = fs::read(&path).unwrap();
        let mut profile: Value = serde_json::from_slice(&original).unwrap();
        profile["inferenceGatewayApiKey"] = json!("__sealed__:v1:Zml4dHVyZQ==");
        let protected = serde_json::to_vec(&profile).unwrap();
        fs::write(&path, &protected).unwrap();
        let report = inspect(&f.state, &app).await;
        assert_eq!(report.scope, scope);
        assert!(report.issues.is_empty(), "{report:?}");
        assert_eq!(
            serde_json::to_value(&report).unwrap()["desktopKeyProtected"],
            true
        );
        let status = desktop::get_status(&f.state.db, scope == Scope::Proxy).unwrap();
        assert!(serde_json::to_value(status).unwrap()["gatewayTokenMatchesProvider"].is_null());
        assert!(!reapply(&f.state, app.clone()).unwrap());
        assert_eq!(fs::read(&path).unwrap(), protected);

        let expected_url = profile["inferenceGatewayBaseUrl"].clone();
        profile["inferenceGatewayBaseUrl"] = json!("https://unrelated.invalid/v1");
        fs::write(&path, serde_json::to_vec(&profile).unwrap()).unwrap();
        assert_eq!(
            inspect(&f.state, &app).await.issues,
            [Issue::EndpointMismatch]
        );
        profile["inferenceGatewayBaseUrl"] = expected_url;
        for (value, issue) in [
            ("", Issue::KeyMissing),
            ("__sealed__:v1:", Issue::KeyMismatch),
            ("__sealed__:v1:!invalid", Issue::KeyMismatch),
            ("sk-different-fixture", Issue::KeyMismatch),
        ] {
            profile["inferenceGatewayApiKey"] = json!(value);
            fs::write(&path, serde_json::to_vec(&profile).unwrap()).unwrap();
            let result = inspect(&f.state, &app).await;
            assert!(!result.desktop_key_protected);
            assert_eq!(result.issues, [issue]);
        }
        fs::write(&path, original).unwrap();
    }
    controller::exit(&f.state, &app).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn official_login_stays_separate_from_the_codex_route_and_real_bearer() {
    let f = Fixture::new().await;
    let app = AppType::Codex;
    let mut settings = crate::settings::get_settings();
    settings.preserve_codex_official_auth_on_switch = true;
    crate::settings::update_settings(settings).unwrap();
    let auth_path = crate::codex_config::get_codex_auth_path();
    fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
    let login = br#"{"auth_mode":"chatgpt","tokens":{"access_token":"fixture-access","refresh_token":"fixture-refresh","account_id":"fixture-user"}}"#;
    fs::write(&auth_path, login).unwrap();
    f.stage(&app);
    f.enable(&app);
    f.clean(&app, Scope::Direct).await;
    controller::enter_with_route(&f.state, &app, false, Some(provider_id(&app)))
        .await
        .unwrap();
    f.clean(&app, Scope::Proxy).await;
    controller::exit(&f.state, &app).await.unwrap();
    f.clean(&app, Scope::Direct).await;
    let path = crate::codex_config::get_codex_config_path();
    let mut config = fs::read_to_string(&path)
        .unwrap()
        .parse::<DocumentMut>()
        .unwrap();
    assert_eq!(
        config["model_providers"]["custom"]["requires_openai_auth"].as_bool(),
        Some(true)
    );
    config["model_providers"]["custom"]["experimental_bearer_token"] =
        toml_edit::value("wrong-fixture");
    fs::write(&path, config.to_string()).unwrap();
    assert!(inspect(&f.state, &app)
        .await
        .issues
        .contains(&Issue::KeyMismatch));
    assert!(reapply(&f.state, app.clone()).unwrap());
    f.clean(&app, Scope::Direct).await;
    assert_eq!(fs::read(&auth_path).unwrap(), login);
    config["model_providers"]["custom"]["experimental_bearer_token"] = toml_edit::value(KEY);
    config["model_providers"]["custom"]["env_key"] = toml_edit::value("FIXTURE_OTHER_KEY");
    fs::write(&path, config.to_string()).unwrap();
    assert!(inspect(&f.state, &app)
        .await
        .issues
        .contains(&Issue::AuthSource));
    fs::write(&path, "model_provider = 'missing'\n[model_providers.dormant]\nbase_url='https://puppyrouter.com/v1'\n").unwrap();
    assert!(inspect(&f.state, &app)
        .await
        .issues
        .contains(&Issue::CodexProviderTableMissing));
    fs::write(&path, "[broken").unwrap();
    assert!(inspect(&f.state, &app)
        .await
        .issues
        .contains(&Issue::CodexConfigInvalid));
    assert!(!reapply(&f.state, app.clone()).unwrap());
    assert_eq!(fs::read_to_string(path).unwrap(), "[broken");
    assert_eq!(fs::read(auth_path).unwrap(), login);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn stage_diagnosis_respects_direct_selection_route_and_published_stack_members() {
    let f = Fixture::new().await;
    let app = AppType::Claude;
    let mut other = f.stage(&app);
    other.id = "fixture-other".into();
    other.name = "Other".into();
    other.meta = None;
    f.state.db.save_provider(&app, &other).unwrap();
    ProviderService::switch(&f.state, app.clone(), &other.id).unwrap();
    assert!(!reapply(&f.state, app.clone()).unwrap());
    assert_eq!(
        inspect(&f.state, &app).await.issues,
        [Issue::ProviderNotCurrent]
    );
    controller::enter_with_route(&f.state, &app, false, Some(&other.id))
        .await
        .unwrap();
    assert_eq!(
        inspect(&f.state, &app).await.issues,
        [Issue::ProxyNotSelected]
    );
    assert!(enable_staged_direct(&f.state, app.clone(), provider_id(&app), None).is_err());
    assert_eq!(
        inspect(&f.state, &app).await.issues,
        [Issue::ProxyNotSelected]
    );
    controller::enter_with_route(&f.state, &app, true, Some(&other.id))
        .await
        .unwrap();
    controller::set_stack_member(&f.state, &app, provider_id(&app), true)
        .await
        .unwrap();
    f.clean(&app, Scope::Proxy).await;
    controller::set_stack_member(&f.state, &app, provider_id(&app), false)
        .await
        .unwrap();
    assert_eq!(
        inspect(&f.state, &app).await.issues,
        [Issue::ProxyNotSelected]
    );
    controller::exit(&f.state, &app).await.unwrap();
    let staged = inspect(&f.state, &app).await;
    assert!(enable_staged_direct(
        &f.state,
        app.clone(),
        provider_id(&app),
        Some("old-account")
    )
    .is_err());
    enable_staged_direct(
        &f.state,
        app.clone(),
        provider_id(&app),
        staged.selection.as_deref(),
    )
    .unwrap();
    f.clean(&app, Scope::Direct).await;
    let agy = AppType::Agy;
    f.stage(&agy);
    assert_eq!(
        inspect(&f.state, &agy).await.issues,
        [Issue::ProviderNotCurrent]
    );
    assert!(!crate::agy_config::gateway_config_path().exists());
    let staged = inspect(&f.state, &agy).await;
    enable_staged_direct(
        &f.state,
        agy.clone(),
        provider_id(&agy),
        staged.selection.as_deref(),
    )
    .unwrap();
    f.clean(&agy, Scope::Direct).await;
    assert!(!crate::agy_config::settings_path().exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn one_drifted_workbuddy_model_or_dsh_profile_fails_the_check() {
    let f = Fixture::new().await;
    let app = AppType::WorkBuddy;
    let mut row = f.stage(&app);
    row.settings_config["models"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"other-fixture"}));
    ProviderService::update(&f.state, app.clone(), None, row.clone()).unwrap();
    let mut wrong_endpoint = row.clone();
    wrong_endpoint.settings_config["models"][0]["url"] = json!("https://other.invalid/v1");
    f.state.db.save_provider(&app, &wrong_endpoint).unwrap();
    let staged = inspect(&f.state, &app).await;
    assert!(staged.issues.contains(&Issue::SavedConfigInvalid));
    assert!(!staged.allows_cloud_repair(staged.scope));
    f.state.db.save_provider(&app, &row).unwrap();
    f.enable(&app);
    f.clean(&app, Scope::Native).await;
    let path = crate::workbuddy_config::config_path();
    let mut disk: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    disk["availableModels"] = json!(["other-fixture"]);
    fs::write(&path, serde_json::to_vec(&disk).unwrap()).unwrap();
    assert_eq!(
        inspect(&f.state, &app).await.issues,
        [Issue::NativeDisabled]
    );
    disk.as_object_mut().unwrap().remove("availableModels");
    disk["models"][1].as_object_mut().unwrap().remove("apiKey");
    disk["models"][1]["url"] = json!("https://other.invalid/v1/chat/completions");
    let bytes = serde_json::to_vec(&disk).unwrap();
    fs::write(&path, &bytes).unwrap();
    let report = inspect(&f.state, &app).await;
    assert!(
        report.issues.contains(&Issue::KeyMissing)
            && report.issues.contains(&Issue::EndpointMismatch)
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);
    reapply(&f.state, app.clone()).unwrap();
    f.clean(&app, Scope::Native).await;
    let dsh = AppType::Dsh;
    f.stage(&dsh);
    f.enable(&dsh);
    f.clean(&dsh, Scope::Native).await;
    let path = crate::dsh_config::profile_path("desktop");
    let text = fs::read_to_string(&path)
        .unwrap()
        .replace("https://puppyrouter.com/v1", "https://other.invalid/v1");
    fs::write(&path, &text).unwrap();
    assert_eq!(
        inspect(&f.state, &dsh).await.issues,
        [Issue::NativeProfileConflict]
    );
    assert!(!reapply(&f.state, dsh.clone()).unwrap());
    assert_eq!(fs::read_to_string(path).unwrap(), text);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn pi_and_omp_cloud_selection_overrides_only_model_credentials() {
    let f = Fixture::new().await;
    for app in [AppType::Pi, AppType::Omp] {
        let mut row = f.stage(&app);
        row.settings_config["models"][0]["apiKey"] = json!("old-fixture");
        row.settings_config["modelOverrides"] =
            json!({"other-model":{"baseUrl":"https://example.invalid","contextWindow":32000}});
        let row = puppyrouter::with_api_key(&app, &row, KEY).unwrap();
        assert!(row.settings_config["models"][0].get("apiKey").is_none());
        assert_eq!(
            row.settings_config["modelOverrides"]["other-model"],
            json!({"contextWindow":32000})
        );
        ProviderService::update(&f.state, app.clone(), None, row).unwrap();
        f.enable(&app);
        f.clean(&app, Scope::Native).await;
    }
    let app = AppType::Pi;
    let id = provider_id(&app);
    let before = crate::pi_config::read_pi_native_provider(id)
        .unwrap()
        .unwrap();
    let mut drift = before.clone();
    drift["models"][0]["apiKey"] = json!("other-fixture");
    crate::pi_config::replace_pi_provider(id, &before, &drift).unwrap();
    assert_eq!(inspect(&f.state, &app).await.issues, [Issue::KeyMismatch]);
    reapply(&f.state, app.clone()).unwrap();
    f.clean(&app, Scope::Native).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_disabled_mcode_card_preserves_the_clients_choice() {
    let f = Fixture::new().await;
    let app = AppType::Mcode;
    let row = f.stage(&app);
    f.enable(&app);
    let mut disabled = row.settings_config;
    disabled["enabled"] = json!(false);
    crate::mcode_config::set_provider(&row.id, disabled.clone()).unwrap();
    assert_eq!(
        inspect(&f.state, &app).await.issues,
        [Issue::NativeDisabled]
    );
    assert!(!reapply(&f.state, app.clone()).unwrap());
    assert_eq!(
        crate::mcode_config::get_providers().unwrap()[&row.id],
        disabled
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn inspection_preserves_stale_preferences_and_reads_the_native_opencode_format() {
    use crate::provider::OpenCodeConfigFormat;
    let f = Fixture::new().await;
    let claude = AppType::Claude;
    f.stage(&claude);
    f.enable(&claude);
    let path = crate::config::get_claude_settings_path();
    let original = fs::read(&path).unwrap();
    crate::settings::set_current_provider(&claude, Some("deleted-fixture-card")).unwrap();
    let _report = inspect(&f.state, &claude).await;
    assert_eq!(
        current::local_direct_pointer(&claude).as_deref(),
        Some("deleted-fixture-card")
    );
    assert_eq!(fs::read(path).unwrap(), original);

    let app = AppType::OpenCode;
    let mut row = f.stage(&app);
    row.settings_config = json!({"package":"@ai-sdk/openai-compatible","settings":{"baseURL":"https://puppyrouter.com/v1","apiKey": KEY}});
    row.meta
        .get_or_insert_with(Default::default)
        .opencode_config_format = Some(OpenCodeConfigFormat::V2);
    ProviderService::update(&f.state, app.clone(), None, row.clone()).unwrap();
    f.enable(&app);
    f.clean(&app, Scope::Native).await;
    row.settings_config["settings"]["apiKey"] = json!("old-fixture");
    crate::opencode_config::set_provider_with_format(
        &row.id,
        row.settings_config,
        OpenCodeConfigFormat::V2,
    )
    .unwrap();
    assert_eq!(inspect(&f.state, &app).await.issues, [Issue::KeyMismatch]);
    reapply(&f.state, app.clone()).unwrap();
    f.clean(&app, Scope::Native).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn fresh_cards_require_a_saved_key_and_never_repair_the_client() {
    let f = Fixture::new().await;
    for app in AppType::all() {
        let report = inspect(&f.state, &app).await;
        assert!(
            report.issues.contains(&Issue::SavedKeyMissing),
            "{app:?}: {report:?}"
        );
        assert!(
            !report.issues.contains(&Issue::SavedConfigInvalid),
            "{app:?}: {report:?}"
        );
        if app.spec().route_mode {
            assert!(enable_staged_direct(&f.state, app.clone(), provider_id(&app), None).is_err());
        }
        assert!(!reapply(&f.state, app).unwrap());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn context_upgrade_updates_the_nine_native_profiles_without_switching_keys() {
    use crate::services::provider::context_window::{decide, initialize, Action};
    let f = Fixture::new().await;
    let apps = [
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
    let read = |app: &AppType| {
        let mut row = f
            .state
            .db
            .get_provider_by_id(provider_id(app), app)
            .unwrap()
            .unwrap();
        let live = if *app == AppType::Dsh {
            crate::dsh_config::get_providers()
                .unwrap()
                .shift_remove(&row.id)
        } else {
            native_entry(app, &mut row).unwrap()
        };
        (row.settings_config, live.unwrap())
    };
    for app in &apps {
        let mut row = f.stage(app);
        let new = row.settings_config.to_string();
        assert!(new.contains("512000"), "{app:?}");
        row.settings_config = serde_json::from_str(&new.replace("512000", "128000")).unwrap();
        if *app == AppType::Copilot {
            let model = row.settings_config["models"][0].as_object_mut().unwrap();
            assert_eq!(model.remove("maxPromptTokens"), Some(json!(495616)));
        }
        f.state.db.save_provider(app, &row).unwrap();
        if matches!(app, AppType::Kimi | AppType::Copilot | AppType::Qoder) {
            ProviderService::add_to_live_config(&f.state, app.clone(), &row.id).unwrap();
        } else {
            f.enable(app);
        }
    }
    initialize(&f.state).unwrap();
    assert!(decide(&f.state, Action::Check).unwrap());
    let before = apps.each_ref().map(read);
    decide(&f.state, Action::Apply).unwrap();
    for (app, (saved, live)) in apps.iter().zip(before) {
        let (next_saved, next_live) = read(app);
        assert!(live.to_string().contains("128000"), "{app:?}");
        for (source, old, new) in [("saved", saved, next_saved), ("live", live, next_live)] {
            let mut expected: Value =
                serde_json::from_str(&old.to_string().replace("128000", "512000")).unwrap();
            if *app == AppType::Copilot {
                expected["models"][0]["maxPromptTokens"] = json!(495616);
            }
            assert!(expected == new, "unexpected change in {app:?} {source}");
        }
        f.clean(app, Scope::Native).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn every_writable_client_round_trips_drift_without_changing_the_saved_card() {
    let f = Fixture::new().await;
    for app in AppType::all() {
        if app == AppType::ClaudeDesktop && !desktop::is_supported_platform() {
            continue;
        }
        // Each client exercises synchronous switch operations as well as async
        // reads. Refill Tokio's cooperative budget before the next client.
        tokio::task::yield_now().await;
        let saved = f.stage(&app);
        if matches!(app, AppType::Kimi | AppType::Copilot | AppType::Qoder) {
            ProviderService::add_to_live_config(&f.state, app.clone(), &saved.id).unwrap();
        } else {
            f.enable(&app);
        }
        let row = || {
            f.state
                .db
                .get_provider_by_id(&saved.id, &app)
                .unwrap()
                .unwrap()
        };
        let before = serde_json::to_value(row()).unwrap();
        let scope = if app.spec().additive {
            Scope::Native
        } else {
            Scope::Direct
        };
        f.clean(&app, scope).await;
        let drift = puppyrouter::with_api_key(&app, &row(), "sk-fixture-drift").unwrap();
        assert!(
            write_existing_client(&f.state, &app, &drift).unwrap(),
            "{app:?}"
        );
        let report = inspect(&f.state, &app).await;
        assert_eq!(report.issues, [Issue::KeyMismatch], "{app:?}");
        assert!(reapply(&f.state, app.clone()).unwrap(), "{app:?}");
        f.clean(&app, scope).await;
        assert_eq!(serde_json::to_value(row()).unwrap(), before, "{app:?}");
        assert!(
            !reapply(&f.state, app.clone()).unwrap(),
            "{app:?} already repaired"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn official_and_api_round_trip_repair_follows_current_card_only() {
    use effective::Source;
    let f = Fixture::new().await;
    f.state.db.init_default_official_providers().unwrap();
    crate::services::provider::official_account_cards::ensure_agy_native_login_card(
        &f.state.db,
        |_| false,
    )
    .unwrap();
    for app in AppType::all().filter(|a| a.spec().route_mode || *a == AppType::ClaudeDesktop) {
        if app == AppType::ClaudeDesktop && !desktop::is_supported_platform() {
            continue;
        }
        tokio::task::yield_now().await;
        let id =
            crate::database::official_seed_for_app(&app).map_or("agy-official", |seed| seed.id);
        let saved = f.stage(&app);
        f.enable(&app);
        let api = inspect(&f.state, &app).await;
        assert_eq!(api.effective, Some(Source::ApiKey), "{app:?} {api:?}");
        assert!(api.issues.is_empty(), "{app:?} {api:?}");
        ProviderService::switch(&f.state, app.clone(), id)
            .unwrap_or_else(|e| panic!("{app:?} {e}"));
        let official = inspect(&f.state, &app).await;
        assert_eq!(
            official.effective,
            Some(Source::Official),
            "{app:?} {official:?}"
        );
        assert_eq!(official.issues, [Issue::ProviderNotCurrent], "{app:?}");
        let selection = official.selection.unwrap();
        assert!(!restore_official(&f.state, app.clone(), &selection, None).unwrap());
        write_existing_client(&f.state, &app, &saved).unwrap();
        let drift = inspect(&f.state, &app).await;
        assert!(
            drift.issues.contains(&Issue::OfficialConfigMismatch),
            "{app:?} {drift:?}"
        );
        assert!(!drift.allows_cloud_repair(Scope::Staged));
        assert!(!restore_official(&f.state, app.clone(), &selection, None).unwrap());
        let selection = drift.selection.unwrap();
        assert!(!reapply(&f.state, app.clone()).unwrap());
        assert!(
            restore_official(&f.state, app.clone(), &selection, None).unwrap(),
            "{app:?}"
        );
        let restored = inspect(&f.state, &app).await;
        assert_eq!(
            restored.effective,
            Some(Source::Official),
            "{app:?} {restored:?}"
        );
        assert_eq!(restored.issues, [Issue::ProviderNotCurrent], "{app:?}");
        f.enable(&app);
        assert!(!restore_official(&f.state, app.clone(), &selection, None).unwrap());
        f.clean(&app, Scope::Direct).await;
        assert_eq!(
            f.state
                .db
                .get_provider_by_id(provider_id(&app), &app)
                .unwrap()
                .unwrap()
                .resolve_usage_credentials(&app)
                .1,
            KEY
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn codex_diagnosis_respects_profile_overrides_and_does_not_rewrite_them() {
    let f = Fixture::new().await;
    let app = AppType::Codex;
    f.stage(&app);
    f.enable(&app);
    let path = crate::codex_config::get_codex_config_path();
    let config = fs::read_to_string(&path).unwrap();
    for field in [
        "model_provider = 'elsewhere'",
        "openai_base_url = 'https://other.invalid/v1'",
        "experimental_bearer_token = 'fixture'",
    ] {
        let override_config = format!("profile = 'work'\n{config}\n[profiles.work]\n{field}\n");
        fs::write(&path, &override_config).unwrap();
        let report = inspect(&f.state, &app).await;
        assert_eq!(report.effective, Some(effective::Source::External));
        assert_eq!(report.issues, [Issue::ExternalAuth]);
        assert!(!reapply(&f.state, app.clone()).unwrap());
        assert!(!reapply_checked(&f.state, app.clone(), Some((Scope::Direct, KEY))).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), override_config);
    }
    fs::write(
        &path,
        format!("profile='work'\n{config}\n[profiles.work]\nmodel_provider='custom'\n"),
    )
    .unwrap();
    f.clean(&app, Scope::Direct).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn qoder_saved_key_survives_native_edits_and_default_selection() {
    let f = Fixture::new().await;
    let app = AppType::Qoder;
    let row = f.stage(&app);
    let id = row.id.as_str();
    ProviderService::add_to_live_config(&f.state, app.clone(), id).unwrap();
    let before = inspect(&f.state, &app).await;
    assert_eq!(before.effective, Some(effective::Source::Official));
    let drift = puppyrouter::with_api_key(&app, &row, "sk-qoder-drift").unwrap();
    write_existing_client(&f.state, &app, &drift).unwrap();
    ProviderService::list(&f.state, app.clone()).unwrap();
    assert_eq!(inspect(&f.state, &app).await.issues, [Issue::KeyMismatch]);
    f.enable(&app);
    let after = inspect(&f.state, &app).await;
    assert_eq!(after.effective, Some(effective::Source::NativeDefault));
    assert!(after.issues.is_empty());
    assert_eq!(
        f.state
            .db
            .get_provider_by_id(id, &app)
            .unwrap()
            .unwrap()
            .resolve_usage_credentials(&app)
            .1,
        KEY
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn native_codex_key_and_login_follow_codex_resolution_rules() {
    let f = Fixture::new().await;
    let app = AppType::Codex;
    f.state.db.init_default_official_providers().unwrap();
    f.stage(&app);
    f.enable(&app);
    ProviderService::switch(
        &f.state,
        app.clone(),
        crate::database::CODEX_OFFICIAL_PROVIDER_ID,
    )
    .unwrap();
    let auth = crate::codex_config::get_codex_auth_path();
    for (mode, expected) in [
        (None, effective::Source::ApiKey),
        (Some("apikey"), effective::Source::ApiKey),
        (Some("chatgpt"), effective::Source::Official),
    ] {
        let mixed = json!({"auth_mode":mode,"OPENAI_API_KEY":"native-fixture","tokens":{"access_token":"fixture-access"}});
        let original = mixed.to_string();
        fs::write(&auth, &original).unwrap();
        let report = inspect(&f.state, &app).await;
        assert_eq!(report.effective, Some(expected));
        assert_eq!(report.issues, [Issue::ProviderNotCurrent]);
        assert!(!restore_official(
            &f.state,
            app.clone(),
            report.selection.as_deref().unwrap(),
            None
        )
        .unwrap());
        assert_eq!(fs::read_to_string(&auth).unwrap(), original);
        assert!(!serde_json::to_string(&report).unwrap().contains("fixture"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn codex_missing_config_can_be_repaired_without_touching_the_login_or_an_external_catalog() {
    let f = Fixture::new().await;
    let app = AppType::Codex;
    f.stage(&app);
    f.enable(&app);
    let path = crate::codex_config::get_codex_config_path();
    let external = path.parent().unwrap().join("local-model-catalog.json");
    fs::write(&external, b"untouched-external-fixture").unwrap();
    fs::remove_file(&path).unwrap();
    let report = inspect(&f.state, &app).await;
    assert!(
        report.issues.contains(&Issue::CodexProviderTableMissing),
        "{report:?}"
    );
    assert!(reapply(&f.state, app.clone()).unwrap());
    f.clean(&app, Scope::Direct).await;
    assert_eq!(fs::read(&external).unwrap(), b"untouched-external-fixture");
    assert!(!crate::codex_config::get_codex_auth_path().exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn codex_repair_keeps_a_user_catalog_reference_out_of_both_saved_cards() {
    let f = Fixture::new().await;
    f.state.db.init_default_official_providers().unwrap();
    let app = AppType::Codex;
    let saved = f.stage(&app);
    f.enable(&app);
    let path = crate::codex_config::get_codex_config_path();
    let catalog = "local-model-catalog.json";
    let external = path.parent().unwrap().join(catalog);
    fs::write(&external, b"catalog-fixture").unwrap();
    let set_reference = || {
        let mut doc = fs::read_to_string(&path)
            .unwrap()
            .parse::<DocumentMut>()
            .unwrap();
        doc[codex::MODEL_CATALOG_JSON] = toml_edit::value(catalog);
        fs::write(&path, doc.to_string()).unwrap();
    };
    let assert_preserved = |id: &str| {
        let doc = fs::read_to_string(&path)
            .unwrap()
            .parse::<DocumentMut>()
            .unwrap();
        assert_eq!(doc[codex::MODEL_CATALOG_JSON].as_str(), Some(catalog));
        assert_eq!(fs::read(&external).unwrap(), b"catalog-fixture");
        let row = f.state.db.get_provider_by_id(id, &app).unwrap().unwrap();
        assert!(!string(&row.settings_config, "/config").contains(catalog));
    };
    set_reference();
    let drift = fs::read_to_string(&path)
        .unwrap()
        .replace(KEY, "wrong-fixture");
    fs::write(&path, drift).unwrap();
    assert!(reapply(&f.state, app.clone()).unwrap());
    f.clean(&app, Scope::Direct).await;
    assert_preserved(&saved.id);
    assert!(reapply_checked(&f.state, app.clone(), Some((Scope::Direct, KEY))).unwrap());
    assert_preserved(&saved.id);
    let official = crate::database::CODEX_OFFICIAL_PROVIDER_ID;
    ProviderService::switch(&f.state, app.clone(), official).unwrap();
    write_existing_client(&f.state, &app, &saved).unwrap();
    set_reference();
    let drift = inspect(&f.state, &app).await;
    assert!(restore_official(&f.state, app.clone(), &drift.selection.unwrap(), None).unwrap());
    assert_preserved(official);
    assert_eq!(
        inspect(&f.state, &app).await.effective,
        Some(effective::Source::Official)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn route_repair_preserves_stack_members_and_rejects_a_different_mode() {
    let f = Fixture::new().await;
    let app = AppType::Claude;
    let mut other = f.stage(&app);
    other.id = "fixture-stack".into();
    other.name = "Custom".into();
    other.meta = None;
    f.state.db.save_provider(&app, &other).unwrap();
    f.enable(&app);
    controller::enter_with_route(&f.state, &app, false, Some(provider_id(&app)))
        .await
        .unwrap();
    let route = inspect(&f.state, &app).await.selection.unwrap();
    controller::enter_with_route(&f.state, &app, true, Some(provider_id(&app)))
        .await
        .unwrap();
    controller::set_stack_member(&f.state, &app, &other.id, true)
        .await
        .unwrap();
    let stack_before = device::stack(&DeviceStore::for_device(), app.as_str()).unwrap();
    fs::write(
        crate::config::get_claude_settings_path(),
        r#"{"theme":"dark"}"#,
    )
    .unwrap();
    assert!(!restore_proxy(&f.state, &app, &route).await.unwrap());
    let selected = inspect(&f.state, &app).await.selection.unwrap();
    assert!(restore_proxy(&f.state, &app, &selected).await.unwrap());
    f.clean(&app, Scope::Proxy).await;
    let restored = read_client(&app).unwrap();
    assert_eq!(restored["theme"], "dark");
    assert!(!restored.to_string().contains(KEY));
    assert_eq!(
        device::stack(&DeviceStore::for_device(), app.as_str()).unwrap(),
        stack_before
    );
    controller::exit(&f.state, &app).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn delayed_cloud_repair_cannot_overwrite_an_edit_or_a_new_official_selection() {
    let f = Fixture::new().await;
    f.state.db.init_default_official_providers().unwrap();
    let app = AppType::Codex;
    let original = f.stage(&app);
    f.enable(&app);
    let report = inspect(&f.state, &app).await;
    let saved = f
        .state
        .db
        .get_provider_by_id(&original.id, &app)
        .unwrap()
        .unwrap();
    let next = puppyrouter::with_api_key(&app, &saved, "cloud-new-fixture").unwrap();
    let apply = |previous: &Provider, diagnosis: &Report| {
        ProviderService::update_checked(
            &f.state,
            app.clone(),
            None,
            next.clone(),
            Some(puppyrouter::CloudSelection {
                original: previous,
                diagnostic: Some((diagnosis.scope, diagnosis.selection.as_deref())),
            }),
        )
    };
    ProviderService::switch(
        &f.state,
        app.clone(),
        crate::database::CODEX_OFFICIAL_PROVIDER_ID,
    )
    .unwrap();
    let path = crate::codex_config::get_codex_config_path();
    let official_config = fs::read(&path).unwrap();
    let current = f
        .state
        .db
        .get_provider_by_id(&original.id, &app)
        .unwrap()
        .unwrap();
    // Even a fresh row does not make the old direct diagnosis current.
    assert!(apply(&current, &report).is_err());
    assert!(fs::read(&path).unwrap() == official_config);
    let staged = inspect(&f.state, &app).await;
    let mut edited = current.clone();
    edited.notes = Some("user change".into());
    f.state.db.save_provider(&app, &edited).unwrap();
    assert!(apply(&current, &staged).is_err());
    let latest = f
        .state
        .db
        .get_provider_by_id(&original.id, &app)
        .unwrap()
        .unwrap();
    assert_eq!(latest.notes.as_deref(), Some("user change"));
    assert_eq!(latest.resolve_usage_credentials(&app).1, KEY);
    assert!(fs::read(&path).unwrap() == official_config);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn cloud_repair_uses_the_actual_update_path_and_never_replaces_a_manual_catalog() {
    let f = Fixture::new().await;
    let app = AppType::Codex;
    let id = f.stage(&app).id;
    f.enable(&app);
    let path = crate::codex_config::get_codex_config_path();
    let mut config = fs::read_to_string(&path)
        .unwrap()
        .parse::<DocumentMut>()
        .unwrap();
    config[codex::MODEL_CATALOG_JSON] = toml_edit::value("local-model-catalog.json");
    fs::write(&path, config.to_string()).unwrap();
    let original = f.state.db.get_provider_by_id(&id, &app).unwrap().unwrap();
    let next = puppyrouter::with_api_key(&app, &original, "cloud-verified-fixture").unwrap();
    let report = inspect(&f.state, &app).await;
    ProviderService::update_checked(
        &f.state,
        app.clone(),
        None,
        next,
        Some(puppyrouter::CloudSelection {
            original: &original,
            diagnostic: Some((report.scope, report.selection.as_deref())),
        }),
    )
    .unwrap();
    f.clean(&app, Scope::Direct).await;
    assert!(fs::read_to_string(&path)
        .unwrap()
        .contains("local-model-catalog.json"));
    assert!(!path
        .parent()
        .unwrap()
        .join("local-model-catalog.json")
        .exists());
    let latest = f.state.db.get_provider_by_id(&id, &app).unwrap().unwrap();
    assert!(!string(&latest.settings_config, "/config").contains("local-model-catalog.json"));
    assert_eq!(
        latest.resolve_usage_credentials(&app).1,
        "cloud-verified-fixture"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn adding_an_api_card_preserves_official_kimi_and_auto_copilot_defaults() {
    let f = Fixture::new().await;
    for (app,path,config) in [
        (AppType::Kimi,crate::kimi_config::config_path(),
          "default_model='signed-in'\n[models.signed-in]\nprovider='login'\nmodel='model'\n[providers.login]\ntype='kimi'\n[providers.login.oauth]\nkey='fixture'"),
        (AppType::Copilot, crate::copilot_config::settings_path(),r#"{"model":"auto"}"#)
    ] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path,config).unwrap();
        let saved = f.stage(&app);
        let before = inspect(&f.state,&app).await;
        assert_eq!(before.effective,Some(effective::Source::Official),"{app:?}");
        ProviderService::add_to_live_config(&f.state, app.clone(), &saved.id).unwrap();
        let after = inspect(&f.state,&app).await;
        assert_eq!(after.effective, Some(effective::Source::Official), "{app:?}");
        assert_eq!(after.scope,Scope::Native);
        assert!(after.issues.is_empty(), "{app:?} {:?}", after.issues);
    }
}
