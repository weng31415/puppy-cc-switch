use super::*;
use crate::codex_config::{get_codex_auth_path, get_codex_config_dir, get_codex_config_path};
use crate::database::{Database, CODEX_OFFICIAL_PROVIDER_ID};
use crate::mode::current::{provider_for, Purpose};
use crate::services::ProviderService;
use crate::test_support::TestHome;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde_json::{json, Value};
use serial_test::serial;
use std::fs;

fn fixture() -> (TestHome, AppState) {
    let home = TestHome::new();
    let state = AppState::new(Arc::new(Database::memory().unwrap()));
    state.db.init_default_official_providers().unwrap();
    state
        .db
        .set_current_provider(&AppType::Codex, CODEX_OFFICIAL_PROVIDER_ID)
        .unwrap();
    fs::create_dir_all(get_codex_config_dir()).unwrap();
    (home, state)
}

fn token(claims: Value) -> String {
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"none"}"#);
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
    format!("{header}.{payload}.")
}

fn login(user: &str, workspace: &str, generation: u32) -> Value {
    let id = token(json!({"sub":user, "email":format!("{user}@example.test"),
        "https://api.openai.com/auth":{"chatgpt_account_id":workspace}}));
    let access = token(json!({"exp":4102444800_i64, "generation":generation}));
    crate::codex_config::codex_managed_oauth_auth_value(
        workspace,
        &access,
        Some(&id),
        &format!("fixture-{user}-{generation}"),
        &format!("2026-01-0{generation}T12:00:00Z"),
    )
}

fn set_login(value: &Value) {
    fs::write(get_codex_auth_path(), value.to_string()).unwrap();
}

async fn preview(state: &AppState) -> String {
    let status = state.codex_oauth_manager.local_login_status().await;
    let public = serde_json::to_string(&status).unwrap();
    assert!(!public.contains("token") && !public.contains("fixture-"));
    let LocalLoginStatus::Available { identity, .. } = status else {
        panic!("expected a collectable login")
    };
    identity
}

fn bound_cards(state: &AppState) -> Vec<(String, String)> {
    state
        .db
        .get_all_providers(&AppType::Codex)
        .unwrap()
        .into_values()
        .filter_map(|p| {
            let id = ProviderService::managed_codex_oauth_account_id(&p)?;
            assert_eq!(p.category.as_deref(), Some("official"));
            assert_eq!(p.settings_config, json!({"auth":{}, "config":""}));
            assert!(!serde_json::to_string(&p).unwrap().contains("fixture-"));
            Some((p.id, id))
        })
        .collect()
}

#[tokio::test]
#[serial]
async fn collect_is_explicit_idempotent_and_preserves_native_login() {
    let (_home, state) = fixture();
    let auth = login("alice", "team", 1);
    set_login(&auth);
    let original_auth = fs::read(get_codex_auth_path()).unwrap();
    let config = "model_catalog_json = \"local-model-catalog.json\"\n";
    fs::write(get_codex_config_path(), config).unwrap();
    let identity = preview(&state).await;
    assert!(state.codex_oauth_manager.list_accounts().await.is_empty());
    let (a, b) = tokio::join!(
        collect_login(&state, &identity),
        collect_login(&state, &identity)
    );
    a.unwrap();
    b.unwrap();
    let cards = bound_cards(&state);
    assert_eq!(cards.len(), 1);
    assert!(ProviderService::delete(&state, AppType::Codex, &cards[0].0).is_err());
    assert!(
        matches!(state.codex_oauth_manager.local_login_status().await,
        LocalLoginStatus::Collected { id } if id == cards[0].1)
    );
    assert_eq!(
        provider_for(&state.db, &AppType::Codex, Purpose::Direct)
            .unwrap()
            .as_deref(),
        Some(CODEX_OFFICIAL_PROVIDER_ID)
    );
    assert_eq!(fs::read_to_string(get_codex_config_path()).unwrap(), config);
    assert!(fs::read(get_codex_auth_path()).unwrap() == original_auth);
    let restarted = AppState::new(state.db.clone());
    sync_codex_account_cards(&restarted).await.unwrap();
    assert_eq!(bound_cards(&restarted), cards);
    crate::commands::remove_codex_oauth_account_with_switch_lock(&restarted, &cards[0].1)
        .await
        .unwrap();
    assert!(bound_cards(&restarted).is_empty());
    assert!(!state
        .db
        .provider_exists(&cards[0].0, &AppType::Codex)
        .unwrap());
    assert!(fs::read(get_codex_auth_path()).unwrap() == original_auth);
}

#[tokio::test]
#[serial]
async fn stale_previews_mixed_credentials_and_corrupt_storage_fail_closed() {
    let (_home, state) = fixture();
    let alice = login("alice", "team", 1);
    set_login(&alice);
    let identity = preview(&state).await;
    set_login(&login("bob", "team", 1));
    assert_eq!(
        collect_login(&state, &identity).await.unwrap_err(),
        "codex_local_login_changed"
    );
    let mut mixed = alice.clone();
    mixed["tokens"]["account_id"] = json!("other-workspace");
    set_login(&mixed);
    assert!(matches!(
        state.codex_oauth_manager.local_login_status().await,
        LocalLoginStatus::Incomplete
    ));
    set_login(&json!({"auth_mode":"apikey","OPENAI_API_KEY":"fixture-key"}));
    assert!(matches!(
        state.codex_oauth_manager.local_login_status().await,
        LocalLoginStatus::Unavailable
    ));
    set_login(&alice);
    let store = crate::config::get_app_config_dir().join("codex_oauth_auth.json");
    fs::create_dir_all(store.parent().unwrap()).unwrap();
    fs::write(&store, "{").unwrap();
    assert!(collect_login(&state, &identity).await.is_err());
    assert_eq!(fs::read_to_string(store).unwrap(), "{");
    assert!(bound_cards(&state).is_empty());
    assert!(state.codex_oauth_manager.list_accounts().await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial]
async fn switch_captures_cli_rotation_and_distinguishes_team_members() {
    let (_home, state) = fixture();
    set_login(&login("alice", "team", 1));
    collect_login(&state, &preview(&state).await).await.unwrap();
    let (alice, account) = bound_cards(&state).pop().unwrap();
    set_login(&login("bob", "team", 1));
    collect_login(&state, &preview(&state).await).await.unwrap();
    let cards = bound_cards(&state);
    assert_eq!(cards.len(), 2);
    let bob = &cards.iter().find(|(_, id)| id != &account).unwrap().0;
    set_login(&login("alice", "team", 2));
    ProviderService::switch(&state, AppType::Codex, bob).unwrap();
    let stash =
        fs::read_to_string(crate::config::get_app_config_dir().join("codex-login-stash.json"))
            .unwrap();
    assert!(!stash.contains("fixture-alice"));
    assert!(
        state
            .codex_oauth_manager
            .test_refresh_token_for_account(&account)
            .await
            .as_deref()
            == Some("fixture-alice-2")
    );
    ProviderService::switch(&state, AppType::Codex, &alice).unwrap();
    let current: Value = crate::config::read_json_file(&get_codex_auth_path()).unwrap();
    assert!(current["tokens"]["refresh_token"] == "fixture-alice-2");
    assert_eq!(
        crate::codex_config::extract_codex_auth_user_identity(&current).as_deref(),
        Some("sub:alice")
    );
    ProviderService::switch(&state, AppType::Codex, bob).unwrap();
    ProviderService::switch(&state, AppType::Codex, CODEX_OFFICIAL_PROVIDER_ID).unwrap();
    let followed: Value = crate::config::read_json_file(&get_codex_auth_path()).unwrap();
    assert!(followed["tokens"]["refresh_token"] == "fixture-alice-2");
    assert!(!crate::codex_config::codex_managed_oauth_live_auth_marker_exists());
}

#[tokio::test]
#[serial]
async fn browser_accounts_get_cards_and_existing_bindings_keep_their_settings() {
    let (_home, state) = fixture();
    let manager = &state.codex_oauth_manager;
    manager
        .add_test_account_with_user_identity("account-a", "fixture-access", "alice")
        .await
        .unwrap();
    manager
        .add_test_account_with_user_identity("account-b", "fixture-access", "bob")
        .await
        .unwrap();
    let mut custom = state
        .db
        .get_provider_by_id(CODEX_OFFICIAL_PROVIDER_ID, &AppType::Codex)
        .unwrap()
        .unwrap();
    custom.name = "Personal".into();
    custom.meta = Some(serde_json::from_value(json!({
        "authBinding":{"source":"managed_account","authProvider":"codex_oauth","accountId":"account-a"}
    })).unwrap());
    state.db.save_provider(&AppType::Codex, &custom).unwrap();
    sync_codex_account_cards(&state).await.unwrap();
    sync_codex_account_cards(&state).await.unwrap();
    assert_eq!(bound_cards(&state).len(), 2);
    let kept = state
        .db
        .get_provider_by_id(CODEX_OFFICIAL_PROVIDER_ID, &AppType::Codex)
        .unwrap()
        .unwrap();
    assert_eq!(kept.name, "Personal");
    assert!(!get_codex_auth_path().exists());
    assert!(!get_codex_config_path().exists());
}

#[tokio::test]
#[serial]
async fn same_user_different_workspaces_keep_distinct_bindings_and_default() {
    let (_home, state) = fixture();
    set_login(&login("alice", "plus", 1));
    collect_login(&state, &preview(&state).await).await.unwrap();
    let first = state.codex_oauth_manager.default_account_id().await;
    set_login(&login("alice", "enterprise", 1));
    collect_login(&state, &preview(&state).await).await.unwrap();
    assert_eq!(bound_cards(&state).len(), 2);
    assert_eq!(state.codex_oauth_manager.default_account_id().await, first);
}

#[tokio::test]
#[serial]
async fn card_write_failure_recovers_on_retry_and_keeps_customized_cards() {
    let (_home, state) = fixture();
    set_login(&login("alice", "team", 1));
    let identity = preview(&state).await;
    state.db.conn.lock().unwrap().execute_batch(
        "CREATE TRIGGER fail_codex_card BEFORE INSERT ON providers WHEN NEW.id LIKE 'codex-account-%'
         BEGIN SELECT RAISE(ABORT, 'fixture'); END;"
    ).unwrap();
    assert_eq!(
        collect_login(&state, &identity).await.unwrap_err(),
        "codex_account_card_failed"
    );
    assert!(bound_cards(&state).is_empty());
    state
        .db
        .conn
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_codex_card")
        .unwrap();
    collect_login(&state, &identity).await.unwrap();
    assert_eq!(state.codex_oauth_manager.list_accounts().await.len(), 1);
    let (id, account) = bound_cards(&state).pop().unwrap();
    let mut row = state
        .db
        .get_provider_by_id(&id, &AppType::Codex)
        .unwrap()
        .unwrap();
    row.name = "Work".into();
    state.db.save_provider(&AppType::Codex, &row).unwrap();
    crate::commands::remove_codex_oauth_account_with_switch_lock(&state, &account)
        .await
        .unwrap();
    let kept = state
        .db
        .get_provider_by_id(&id, &AppType::Codex)
        .unwrap()
        .unwrap();
    assert_eq!(kept.name, "Work");
    assert!(ProviderService::managed_codex_oauth_account_id(&kept).is_none());
}
