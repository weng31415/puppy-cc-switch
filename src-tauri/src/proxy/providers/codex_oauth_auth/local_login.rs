//! Collect only the configured Codex file login. The webview receives a display
//! name and an identity check, never a path or any of the OAuth material.
use super::*;
use crate::codex_config::{
    codex_live_auth_is_managed_chatgpt_login, extract_codex_id_token_subject, local_chatgpt_login,
};
use serde_json::Value;

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum LocalLoginStatus {
    Unavailable,
    Incomplete,
    Available { login: String, identity: String },
    Collected { id: String },
}

impl CodexAccountData {
    fn identity(&self) -> Option<(&str, String)> {
        let workspace = self
            .chatgpt_account_id
            .as_deref()
            .unwrap_or(&self.account_id);
        Some((
            workspace,
            extract_codex_id_token_subject(self.id_token.as_deref()?)?,
        ))
    }

    pub(super) fn same_identity(&self, other: &Self) -> bool {
        self.identity()
            .is_some_and(|identity| Some(identity) == other.identity())
    }
}

struct LocalLogin {
    data: CodexAccountData,
    access: CachedAccessToken,
    identity: String,
}

impl LocalLogin {
    fn parse(auth: &Value) -> Option<Self> {
        if auth["auth_mode"]
            .as_str()
            .is_some_and(|mode| mode != "chatgpt")
        {
            return None;
        }
        let field = |key: &str| {
            auth["tokens"][key]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        let workspace = field("account_id")?;
        let id_token = field("id_token")?;
        let subject = extract_codex_id_token_subject(id_token)?;
        let refresh = field("refresh_token")?;
        let access = field("access_token")?;
        let claims = parse_jwt_claims(id_token)?;
        let access_claims = parse_jwt_claims(access);
        for token in std::iter::once(&claims).chain(access_claims.as_ref()) {
            for declared in [
                token.chatgpt_account_id.as_deref(),
                token
                    .openai_auth
                    .as_ref()
                    .and_then(|a| a.chatgpt_account_id.as_deref()),
            ]
            .into_iter()
            .flatten()
            {
                if declared != workspace {
                    return None;
                }
            }
        }
        let now = chrono::Utc::now();
        let obtained = auth["last_refresh"]
            .as_str()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.timestamp_millis())
            .or_else(|| access_claims.as_ref()?.iat?.checked_mul(1000))
            .unwrap_or_default();
        let expires_at_ms = access_claims
            .as_ref()
            .and_then(|c| c.exp)
            .and_then(|exp| exp.checked_mul(1000))
            .unwrap_or(0);
        let identity =
            crate::live::engine::sha256_hex(&serde_json::to_vec(&(workspace, subject)).ok()?);
        Some(Self {
            data: CodexAccountData {
                imported_from_codex: true,
                account_id: Uuid::new_v4().to_string(),
                chatgpt_account_id: Some(workspace.to_owned()),
                email: claims.email.filter(|s| !s.trim().is_empty()),
                refresh_token: refresh.to_owned(),
                authenticated_at: now.timestamp(),
                id_token: Some(id_token.to_owned()),
                token_updated_at_ms: obtained,
            },
            access: CachedAccessToken {
                token: access.to_owned(),
                expires_at_ms,
                obtained_at_ms: obtained,
            },
            identity,
        })
    }
}

impl CodexOAuthManager {
    /// Read-only comparison for diagnostics. A match is not proof that we
    /// wrote this login and never authorizes adopting or deleting credentials.
    pub(crate) async fn matches_local_identity(&self, id: &str, auth: &Value) -> bool {
        let Some(login) = LocalLogin::parse(auth) else {
            return false;
        };
        self.accounts
            .read()
            .await
            .get(id)
            .is_some_and(|account| account.same_identity(&login.data))
    }

    pub(crate) async fn local_login_status(&self) -> LocalLoginStatus {
        let Some(auth) = local_chatgpt_login() else {
            return LocalLoginStatus::Unavailable;
        };
        let Some(login) = LocalLogin::parse(&auth) else {
            return LocalLoginStatus::Incomplete;
        };
        if let Some(account) = self
            .accounts
            .read()
            .await
            .values()
            .find(|a| a.same_identity(&login.data))
        {
            return LocalLoginStatus::Collected {
                id: account.account_id.clone(),
            };
        }
        LocalLoginStatus::Available {
            login: GitHubAccount::from(&login.data).login,
            identity: login.identity,
        }
    }

    /// Serialize with login, refresh and removal. A retry for an existing identity
    /// reuses its local ID and never replaces a newer, independent login.
    pub(crate) async fn collect_local_login(
        &self,
        expected: &str,
    ) -> Result<String, CodexOAuthError> {
        let _lifecycle = self.lifecycle_lock.write().await;
        let auth = local_chatgpt_login().ok_or(CodexOAuthError::LocalLoginChanged)?;
        let mut login = LocalLogin::parse(&auth)
            .filter(|login| login.identity == expected)
            .ok_or(CodexOAuthError::LocalLoginChanged)?;
        if let Some(account) = self
            .accounts
            .read()
            .await
            .values()
            .find(|a| a.same_identity(&login.data))
        {
            return Ok(account.account_id.clone());
        }
        // A failed startup load must not turn an unreadable account file into
        // an empty store that a first import can overwrite.
        self.validate_local_store().await?;
        if local_chatgpt_login().as_ref() != Some(&auth) {
            return Err(CodexOAuthError::LocalLoginChanged);
        }
        // Date an undated generation once, at collection. Later observations
        // without a timestamp must never supersede a different generation.
        if login.data.token_updated_at_ms == 0 {
            login.data.token_updated_at_ms = chrono::Utc::now().timestamp_millis();
            login.access.obtained_at_ms = login.data.token_updated_at_ms;
        }
        let account = self.persist_login(login.data, Some(login.access)).await?;
        Ok(account.id)
    }

    /// Called under the lifecycle and refresh locks. A captured login may
    /// still belong to Codex, before its official provider has been activated.
    /// Use Codex's access token directly rather than racing its refresh.
    async fn adopt_native(
        &self,
        id: &str,
        login: LocalLogin,
    ) -> Result<CachedAccessToken, CodexOAuthError> {
        let outcome = self
            .adopt_account_refresh_token_under_lock(
                id,
                login.data.refresh_token,
                login.data.id_token,
                (login.data.token_updated_at_ms > 0).then_some(login.data.token_updated_at_ms),
                RefreshTokenAdoptionMode::TimestampChecked,
            )
            .await?;
        if !matches!(
            outcome,
            RefreshTokenAdoptionOutcome::Adopted | RefreshTokenAdoptionOutcome::Synchronized { .. }
        ) {
            return Err(Self::ambiguous_live_refresh_error(id));
        }
        let mut access = login.access;
        if access.obtained_at_ms == 0 {
            access.obtained_at_ms = self.accounts.read().await[id].token_updated_at_ms;
        }
        self.access_tokens
            .write()
            .await
            .insert(id.to_owned(), access.clone());
        Ok(access)
    }

    pub(super) async fn native_access(
        &self,
        id: &str,
    ) -> Result<Option<CachedAccessToken>, CodexOAuthError> {
        let Some(account) = self
            .accounts
            .read()
            .await
            .get(id)
            .filter(|a| a.imported_from_codex)
            .cloned()
        else {
            return Ok(None);
        };
        let Some(auth) = local_chatgpt_login() else {
            return Ok(None);
        };
        if codex_live_auth_is_managed_chatgpt_login(&auth, id) {
            return Ok(None);
        }
        let Some(login) = LocalLogin::parse(&auth).filter(|l| account.same_identity(&l.data))
        else {
            return Ok(None);
        };
        let access = self.adopt_native(id, login).await?;
        if access.expires_at_ms > 0 && access.expires_at_ms <= chrono::Utc::now().timestamp_millis()
        {
            return Err(CodexOAuthError::TokenFetchFailed(
                "请先在 Codex 中刷新本机登录后再试".into(),
            ));
        }
        Ok(Some(access))
    }

    /// Capture a CLI rotation before a switch from “Follow Codex login”.
    /// Return the exact file snapshot to guard the subsequent native write.
    pub(crate) async fn prepare_imported_login(
        &self,
    ) -> Result<Option<(String, Value)>, CodexOAuthError> {
        let _lifecycle = self.lifecycle_lock.read().await;
        let Some(auth) = local_chatgpt_login() else {
            return Ok(None);
        };
        let Some(login) = LocalLogin::parse(&auth) else {
            return Ok(None);
        };
        let Some(id) = self
            .accounts
            .read()
            .await
            .values()
            .find(|a| a.imported_from_codex && a.same_identity(&login.data))
            .map(|a| a.account_id.clone())
        else {
            return Ok(None);
        };
        if codex_live_auth_is_managed_chatgpt_login(&auth, &id) {
            return Ok(None);
        }
        let lock = self.get_refresh_lock(&id).await;
        let _guard = lock.lock().await;
        if !self
            .accounts
            .read()
            .await
            .get(&id)
            .is_some_and(|a| a.imported_from_codex)
        {
            return Ok(None);
        }
        self.adopt_native(&id, login).await?;
        Ok(Some((id, auth)))
    }

    pub(crate) fn has_imported_logins(&self) -> bool {
        self.accounts.try_read().map_or(true, |accounts| {
            accounts.values().any(|a| a.imported_from_codex)
        })
    }

    pub(crate) fn has_local_account(&self, id: &str) -> bool {
        self.accounts
            .try_read()
            .map_or(true, |a| a.contains_key(id))
    }

    pub(crate) fn is_imported_account(&self, id: &str) -> bool {
        futures::executor::block_on(self.accounts.read())
            .get(id)
            .is_some_and(|a| a.imported_from_codex)
    }
}
