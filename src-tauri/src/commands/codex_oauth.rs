//! Codex OAuth Tauri Commands
//!
//! 提供 OpenAI ChatGPT Plus/Pro OAuth 认证相关的 Tauri 命令。
//!
//! 大部分认证命令通过通用 `auth_*` 命令（参见 `commands::auth`）暴露给前端，
//! 此处定义 State wrapper 以及 Codex OAuth 专属的订阅额度和模型列表查询命令。

use crate::app_config::AppType;
use crate::proxy::providers::codex_oauth_auth::{
    CodexOAuthError, CodexOAuthManager, LocalLoginStatus,
};
use crate::services::model_fetch::FetchedModel;
use crate::services::subscription::{query_codex_quota, CredentialStatus, SubscriptionQuota};
use crate::store::AppState;
use std::sync::Arc;
use tauri::State;

/// Codex OAuth 认证状态
///
/// `CodexOAuthManager` 内部已使用细粒度锁且所有方法均为 `&self`，因此这里
/// 直接持有 `Arc`，不再包一层 `RwLock`——避免任一命令持有粗粒度锁跨网络刷新
/// 时阻塞其他命令（切换 / 认证中心操作 / token 读取）。
pub struct CodexOAuthState(pub Arc<CodexOAuthManager>);

#[tauri::command]
pub(crate) async fn codex_local_chatgpt_login(
    state: State<'_, AppState>,
) -> Result<LocalLoginStatus, String> {
    Ok(state.codex_oauth_manager.local_login_status().await)
}

async fn ensure_account_cards(state: &AppState) -> Result<(), String> {
    use crate::services::provider::official_account_cards::{sync_app_cards, OfficialAccountEntry};
    let accounts = state
        .codex_oauth_manager
        .list_accounts()
        .await
        .into_iter()
        .map(|account| OfficialAccountEntry {
            id: account.id,
            login: account.login,
        })
        .collect::<Vec<_>>();
    sync_app_cards(&state.db, &AppType::Codex, &accounts)
        .map(|_| ())
        .map_err(|_| "codex_account_card_failed".to_string())
}

#[cfg(test)]
pub(crate) async fn sync_codex_account_cards(state: &AppState) -> Result<(), String> {
    let _guard = state
        .proxy_service
        .lock_switch_for_app(AppType::Codex.as_str())
        .await;
    ensure_account_cards(state).await
}

async fn collect_login(state: &AppState, identity: &str) -> Result<(), String> {
    let _guard = crate::mode::controller::lock_settled(state, &AppType::Codex)
        .await
        .map_err(|_| "codex_local_login_failed".to_string())?;
    let id = state
        .codex_oauth_manager
        .collect_local_login(identity)
        .await
        .map_err(|error| {
            match error {
                CodexOAuthError::LocalLoginChanged => "codex_local_login_changed",
                _ => "codex_local_login_failed",
            }
            .to_string()
        })?;
    ensure_account_cards(state).await?;
    // The shared synchronizer skips unreadable records. Import must not claim
    // success when the account's reserved id was taken by a damaged card.
    let cards = state
        .db
        .get_provider_rows(&AppType::Codex)
        .map_err(|_| "codex_account_card_failed".to_owned())?;
    if !cards.readable.values().any(|card| {
        crate::services::provider::official_account_cards::bound_official_account_id(
            &AppType::Codex,
            card,
        )
        .as_deref()
            == Some(id.as_str())
    }) {
        return Err("codex_account_card_failed".into());
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn collect_codex_local_login(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    identity: String,
) -> Result<(), String> {
    let result = collect_login(state.inner(), &identity).await;
    super::official_cards_sync::emit_official_cards_updated(&app, &AppType::Codex);
    crate::tray::schedule_tray_status_check(&app);
    result
}

#[cfg(test)]
mod local_login_tests;

/// 查询 Codex OAuth (ChatGPT Plus/Pro) 订阅额度
///
/// - `account_id` 未指定时回退到 `CodexOAuthManager` 的默认账号
/// - 没有任何账号时返回 `not_found`，前端 `SubscriptionQuotaView` 会静默不渲染
/// - 复用 `services::subscription::query_codex_quota`，因此 wham/usage 端点协议
///   与 Codex CLI 路径完全一致
#[tauri::command(rename_all = "camelCase")]
pub async fn get_codex_oauth_quota(
    app: tauri::AppHandle,
    app_state: State<'_, crate::store::AppState>,
    account_id: Option<String>,
    state: State<'_, CodexOAuthState>,
) -> Result<SubscriptionQuota, String> {
    let manager = &state.0;

    // 解析最终使用的账号 ID：显式 > 默认账号 > 无账号 (not_found)
    let resolved = match account_id {
        Some(id) => Some(id.trim().to_string()),
        None => manager.default_account_id().await,
    };
    let Some(id) = resolved else {
        return Ok(SubscriptionQuota::not_found("codex_oauth"));
    };

    let result = query_codex_oauth_quota_for(manager, &id).await;
    // Cache by the resolved account, even if the default/binding changes while
    // the request is in flight. Transport errors retain the last good snapshot;
    // authentication/HTTP failures replace it so the tray hides invalid quotas.
    if let Ok(quota) = &result {
        app_state.usage_cache.put_codex_oauth(id, quota.clone());
        crate::tray::schedule_tray_refresh(&app);
    }
    result
}

async fn query_codex_oauth_quota_for(
    manager: &CodexOAuthManager,
    id: &str,
) -> Result<SubscriptionQuota, String> {
    // 获取（必要时自动刷新）access_token
    let token = match manager.get_valid_token_for_account(id).await {
        Ok(t) => t,
        // 网络 / 刷新端点暂时失败不代表登录失效：以 Err 传播，前端 retry 并保留
        // 上次成功值，托盘缓存也不被覆盖；只有确定的凭据问题才标成过期。
        Err(e) if is_transient_token_error(&e) => {
            return Err(format!("Codex OAuth token unavailable: {e}"));
        }
        Err(e) => {
            return Ok(SubscriptionQuota::error(
                "codex_oauth",
                CredentialStatus::Expired,
                format!("Codex OAuth token unavailable: {e}"),
            ));
        }
    };
    let chatgpt_account_id = manager
        .chatgpt_account_id_for_account(id)
        .await
        .map_err(|e| e.to_string())?;

    // 瞬时传输失败以 Err 传播（前端 reject → retry + 保留上次成功值）。
    query_codex_quota(
        &token,
        Some(&chatgpt_account_id),
        "codex_oauth",
        "Codex OAuth access token expired or rejected. Please re-login via PuppyRouter.",
    )
    .await
}

fn is_transient_token_error(error: &CodexOAuthError) -> bool {
    matches!(
        error,
        CodexOAuthError::NetworkError(_)
            | CodexOAuthError::TokenFetchFailed(_)
            | CodexOAuthError::IoError(_)
    )
}

/// 获取 Codex OAuth (ChatGPT Plus/Pro) 可用模型列表
///
/// ChatGPT Codex 反代使用 `chatgpt.com/backend-api/codex/*`，不是 OpenAI 兼容
/// `/v1/models`。这里复用托管 OAuth 账号的 access_token，直接读取 Codex 后端
/// 暴露的模型列表端点。
#[tauri::command(rename_all = "camelCase")]
pub async fn get_codex_oauth_models(
    account_id: Option<String>,
    state: State<'_, CodexOAuthState>,
) -> Result<Vec<FetchedModel>, String> {
    let manager = &state.0;
    let resolved = match account_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        Some(id) => Some(id.to_string()),
        None => manager.default_account_id().await,
    };
    let Some(id) = resolved else {
        return Err("No ChatGPT account available".to_string());
    };

    let token = manager
        .get_valid_token_for_account(&id)
        .await
        .map_err(|e| format!("Codex OAuth token unavailable: {e}"))?;
    let chatgpt_account_id = manager
        .chatgpt_account_id_for_account(&id)
        .await
        .map_err(|e| e.to_string())?;

    crate::services::codex_oauth_models::fetch_models_with_token(&token, &chatgpt_account_id).await
}
