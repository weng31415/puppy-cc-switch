//! Summarize what the native client will read at launch. A matching sign-in
//! file on its own says nothing about which provider will handle a request.
use super::*;
use crate::services::agy_account::AgyAccountManager;
use crate::services::provider::{gemini_direct, official_account_cards};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    Official,
    Managed,
    ApiKey,
    External,
    Proxy,
    NativeDefault,
    NativeOther,
    Unknown,
}

fn codex_source(live: &Value) -> Result<Source, Issue> {
    use crate::codex_config as config;
    let text = string(live, "/config");
    let doc = text
        .parse::<DocumentMut>()
        .map_err(|_| Issue::CodexConfigInvalid)?;
    let selected = doc
        .get("model_provider")
        .and_then(Item::as_str)
        .unwrap_or("openai");
    // Profiles can select a different provider or endpoint at launch. Don't
    // offer to overwrite a profile that the app does not own.
    if codex::check_effective_route(&doc, Some(selected)).is_err() {
        return Ok(Source::External);
    }
    if let Some(table) = active_table(&doc) {
        if codex::declared_auth(table).is_some() {
            return Ok(Source::External);
        }
        if let Some(token) = table
            .get("experimental_bearer_token")
            .and_then(Item::as_str)
            .filter(|s| !s.is_empty())
        {
            return Ok(if token == PROXY_TOKEN_PLACEHOLDER {
                Source::Proxy
            } else {
                Source::ApiKey
            });
        }
        // The unified official session bucket also uses a table named "custom".
        if selected != codex::ROUTE_ID
            || table.get("base_url").is_some()
            || table.get("requires_openai_auth").and_then(Item::as_bool) != Some(true)
        {
            return Ok(Source::External);
        }
    } else if selected != "openai" {
        return Ok(if codex::is_built_in_id(selected) {
            Source::External
        } else {
            Source::Unknown
        });
    } else if doc
        .get("openai_base_url")
        .and_then(Item::as_str)
        .is_some_and(|url| {
            !url.is_empty() && url.trim_end_matches('/') != "https://api.openai.com/v1"
        })
    {
        return Ok(Source::External);
    }
    // Keychain / auto / ephemeral auth is intentionally opaque here. Never
    // turn a leftover auth.json into a claim about those credential stores.
    if config::codex_config_auth_store_mode(text) != config::CodexAuthStoreMode::File {
        return Ok(Source::Official);
    }
    let auth = &live["auth"];
    use config::CodexResolvedAuthMode as Login;
    match auth.as_object().map(config::codex_auth_resolved_mode) {
        Some(Login::ApiKey) if config::extract_codex_auth_api_key(auth).is_some() => {
            return Ok(Source::ApiKey)
        }
        Some(Login::Chatgpt | Login::ChatgptAuthTokens) => {}
        Some(Login::PersonalAccessToken | Login::AgentIdentity) => return Ok(Source::External),
        _ => return Ok(Source::Unknown),
    }
    Ok(Source::Official)
}

fn direct_source(app: &AppType, live: &Value, bound: Option<&str>) -> Result<Source, Issue> {
    Ok(match app {
        AppType::Codex => return codex_source(live),
        AppType::Claude => {
            if claude_uses_other_auth(live) {
                Source::External
            } else if ["/env/ANTHROPIC_AUTH_TOKEN", "/env/ANTHROPIC_API_KEY"]
                .into_iter()
                .any(|path| !string(live, path).is_empty())
            {
                Source::ApiKey
            } else if !string(live, "/env/ANTHROPIC_BASE_URL").is_empty() {
                Source::External
            } else if bound.is_some_and(crate::services::claude_account::snapshot::is_live) {
                Source::Managed
            } else {
                Source::Official
            }
        }
        AppType::ClaudeDesktop => match desktop::gateway_mode().map_err(|_| Issue::ReadFailed)? {
            Some(true) => Source::ApiKey,
            Some(false) => Source::Official,
            None => Source::Unknown,
        },
        AppType::Gemini => match string(live, "/config/security/auth/selectedType") {
            gemini::SELECTED_TYPE_API_KEY => Source::ApiKey,
            gemini::SELECTED_TYPE_OAUTH => Source::Official,
            "" => Source::Unknown,
            _ => Source::External,
        },
        AppType::GrokBuild => {
            let config = string(live, "/config");
            if crate::grok_config::is_official_live_config(config) {
                if let Some(id) = bound {
                    let path = crate::grok_auth::auth_path();
                    let bytes =
                        crate::live::engine::read_current(&path).map_err(|_| Issue::ReadFailed)?;
                    let login = crate::grok_auth::read_live_login(&path, bytes.as_deref())
                        .map_err(|_| Issue::ReadFailed)?;
                    if login.is_some_and(|login| login.user_id == id) {
                        return Ok(Source::Managed);
                    }
                }
                Source::Official
            } else if let Some(model) = crate::grok_config::extract_model_config(config) {
                if model.env_key.is_some() {
                    Source::External
                } else {
                    Source::ApiKey
                }
            } else {
                Source::Unknown
            }
        }
        AppType::Agy if live["gateway"]["enabled"] == true => Source::ApiKey,
        AppType::Agy => Source::Official,
        _ => Source::Unknown,
    })
}

fn official(app: &AppType, row: &Provider) -> bool {
    match app {
        AppType::ClaudeDesktop => desktop::is_official_provider(row),
        AppType::Gemini => gemini_direct::is_official(row),
        _ => official_account_cards::is_official_for_app(app, row),
    }
}

/// Describe a direct selection and, for an official card, detect a stale
/// third-party projection or a different managed user on the same team.
pub(super) async fn direct(
    state: &AppState,
    app: &AppType,
    row: Option<&Provider>,
    live: &Value,
    report: &mut Report,
) -> Result<(), Issue> {
    let bound = row.and_then(|r| official_account_cards::bound_official_account_id(app, r));
    let mut source = direct_source(app, live, bound.as_deref())?;
    // Stale client files may still point to the local proxy after moving
    // back to a direct card. Check the endpoint and the native contract,
    // including Codex's session-preserving route.
    if let Ok((origin, codex_url)) = state.proxy_service.build_proxy_urls().await {
        let uses_proxy = match app {
            AppType::ClaudeDesktop => {
                source == Source::ApiKey
                    && desktop::active_gateway_credentials()
                        .ok()
                        .flatten()
                        .is_some_and(|c| {
                            c.base_url.trim_end_matches('/') == desktop::gateway_base_url(&origin)
                        })
            }
            AppType::Agy => {
                live["gateway"]["enabled"] == true
                    && string(live, "/gateway/apiKey") == PROXY_TOKEN_PLACEHOLDER
                    && string(live, "/gateway/url").trim_end_matches('/')
                        == format!("{origin}{}", crate::live::project::agy::PROXY_PREFIX)
            }
            _ => proxy_matches(app, live, &origin, &codex_url),
        };
        if uses_proxy {
            source = Source::Proxy;
        } else if source == Source::Proxy {
            source = Source::Unknown;
        }
    }
    if *app == AppType::Codex
        && source == Source::Official
        && crate::codex_config::codex_config_auth_store_mode(string(live, "/config"))
            == crate::codex_config::CodexAuthStoreMode::File
    {
        if let Some(id) = bound.as_deref() {
            let auth = &live["auth"];
            if crate::codex_config::codex_auth_matches_recorded_managed_oauth(auth, id)
                .map_err(|_| Issue::ReadFailed)?
                || state
                    .codex_oauth_manager
                    .matches_local_identity(id, auth)
                    .await
            {
                source = Source::Managed;
            }
        }
    }
    report.effective = Some(source);
    let Some(row) = row else { return Ok(()) };
    // Include the local login identity, never its credentials. This also
    // invalidates an old repair if the CLI signed in to a third account.
    let identity = if *app == AppType::Codex && bound.is_some() {
        (
            live.pointer("/auth/tokens/account_id")
                .and_then(Value::as_str),
            crate::codex_config::extract_codex_auth_user_identity(&live["auth"]),
        )
    } else {
        (None, None)
    };
    report.selection = Some(crate::live::engine::sha256_hex(
        format!(
            "{}\0{}\0{}\0{source:?}\0{identity:?}",
            app.as_str(),
            row.id,
            bound.as_deref().unwrap_or("")
        )
        .as_bytes(),
    ));
    if !official(app, row) {
        return Ok(());
    }
    let managed_is_visible = match app {
        AppType::Codex => {
            crate::codex_config::codex_config_auth_store_mode(string(live, "/config"))
                == crate::codex_config::CodexAuthStoreMode::File
        }
        AppType::Claude => crate::services::claude_account::snapshot::active(),
        AppType::GrokBuild => true,
        _ => false,
    };
    match source {
        Source::ApiKey | Source::Proxy | Source::External | Source::Unknown => {
            // A native OpenAI API-key login has no third-party provider to remove.
            // Neither it nor an external profile is fixed by reapplying the official card.
            if *app == AppType::Codex {
                let doc = string(live, "/config")
                    .parse::<DocumentMut>()
                    .map_err(|_| Issue::CodexConfigInvalid)?;
                let target =
                    crate::settings::unify_codex_session_history().then_some(codex::ROUTE_ID);
                if codex::check_effective_route(&doc, target).is_err() {
                    report.flag(Issue::ExternalAuth);
                    return Ok(());
                }
                if active_table(&doc).is_none()
                    && doc.get("openai_base_url").is_none()
                    && doc
                        .get("model_provider")
                        .and_then(Item::as_str)
                        .unwrap_or("openai")
                        == "openai"
                    && bound.is_none()
                {
                    if source != Source::ApiKey {
                        report.flag(Issue::ExternalAuth);
                    }
                    return Ok(());
                }
            }
            report.flag(Issue::OfficialConfigMismatch);
        }
        Source::Official if bound.is_some() && managed_is_visible => {
            report.flag(Issue::OfficialAccountMismatch)
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn native(app: &AppType, report: &mut Report) {
    let owner = |model: String| model.split_once('/').map(|(id, _)| id.to_owned());
    let current = match app {
        AppType::Hermes => crate::hermes_config::get_model_config()
            .ok()
            .flatten()
            .and_then(|m| m.provider),
        AppType::Mcode => crate::mcode_config::default_provider().ok().flatten(),
        AppType::Qoder => {
            let Ok(model) =
                crate::qoder_models::current_model(crate::qoder_config::current_edition())
            else {
                return;
            };
            if model == crate::qoder_models::AUTO_MODEL {
                report.effective = Some(Source::Official);
                return;
            }
            crate::qoder_models::model_owner(&model).map(str::to_owned)
        }
        AppType::Kimi => {
            let Ok(id) = crate::kimi_config::current_provider() else {
                return;
            };
            if id.is_empty() {
                return;
            }
            if crate::kimi_config::get_providers()
                .ok()
                .is_some_and(|rows| {
                    rows.get(&id)
                        .is_some_and(crate::kimi_config::is_official_provider)
                })
            {
                report.effective = Some(Source::Official);
                return;
            }
            Some(id)
        }
        AppType::Copilot => {
            if crate::copilot_config::selected_model()
                .ok()
                .flatten()
                .as_deref()
                == Some("auto")
            {
                report.effective = Some(Source::Official);
                return;
            }
            crate::copilot_config::current_provider()
                .ok()
                .filter(|id| !id.is_empty())
        }
        AppType::Pi => crate::pi_config::read_pi_native_defaults()
            .ok()
            .and_then(|d| d.default_provider),
        AppType::Omp => crate::omp_config::read_default_provider_id().ok().flatten(),
        AppType::OpenCode => crate::opencode_config::get_default_model()
            .ok()
            .flatten()
            .and_then(owner),
        AppType::OpenClaw => crate::openclaw_config::get_default_model()
            .ok()
            .flatten()
            .and_then(|m| owner(m.primary)),
        AppType::Codebuddy => crate::codebuddy_config::default_model_id(),
        _ => None,
    };
    report.effective = current.map(|id| {
        if id == provider_id(app) {
            Source::NativeDefault
        } else {
            Source::NativeOther
        }
    });
}

/// Recheck under the same lock used by a normal switch and invoke that switch
/// with the *current* card. No cloud key, route change or fallback provider.
pub(crate) fn restore_official(
    state: &AppState,
    app: AppType,
    selection: &str,
    agy: Option<&AgyAccountManager>,
) -> Result<bool, AppError> {
    if !app.spec().route_mode {
        return Ok(false);
    }
    let _guard = crate::mode::controller::lock_settled_blocking(state, &app)?;
    let mode = device::mode_state(&DeviceStore::for_device(), app.as_str())?;
    if mode.is_proxy() || (app == AppType::Agy && crate::agy_config::admin_gateway_path().is_some())
    {
        return Ok(false);
    }
    let Some(id) = current::inspect_provider_id(&state.db, &app, &mode)? else {
        return Ok(false);
    };
    let rows = state.db.get_provider_rows(&app)?;
    let Some(row) = rows.readable.get(&id).filter(|r| official(&app, r)) else {
        return Ok(false);
    };
    let mut report = Report::new(Scope::Staged);
    let Ok(live) = read_selected_client(&app) else {
        return Ok(false);
    };
    if futures::executor::block_on(direct(state, &app, Some(row), &live, &mut report)).is_err()
        || report.selection.as_deref() != Some(selection)
        || !matches!(
            report.issues.as_slice(),
            [Issue::OfficialConfigMismatch | Issue::OfficialAccountMismatch]
        )
    {
        return Ok(false);
    }
    if app == AppType::Agy {
        if agy.is_none() && official_account_cards::bound_official_account_id(&app, row).is_some() {
            return Ok(false);
        }
        agy_direct::switch(state, agy, &id)?;
    } else if app == AppType::Codex {
        let target = codex_repair_target(row)?;
        ProviderService::switch_codex_direct(state, &target, &rows.readable)?;
    } else {
        ProviderService::switch_normal(state, app, &id, &rows.readable)?;
    }
    Ok(true)
}
