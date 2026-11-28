use anyhow::Result;
use sqlx::MySqlPool;
use std::{collections::HashMap, sync::Mutex};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Default)]
pub struct LiveSessions(Mutex<HashMap<String, (CancellationToken, usize)>>);

pub struct LiveSession<'a> {
    registry: &'a LiveSessions,
    token: &'a str,
    pub closed: CancellationToken,
}
impl LiveSessions {
    pub fn watch<'a>(&'a self, token: &'a str) -> LiveSession<'a> {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(token.to_owned()).or_default();
        entry.1 += 1;
        LiveSession {
            registry: self,
            token,
            closed: entry.0.clone(),
        }
    }
}
impl Drop for LiveSession<'_> {
    fn drop(&mut self) {
        let mut map = self.registry.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get_mut(self.token) {
            entry.1 -= 1;
            if entry.1 == 0 {
                map.remove(self.token);
            }
        }
    }
}

pub fn valid_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit())
}

pub async fn issue(pool: &MySqlPool, account: u32) -> Result<String> {
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    sqlx::query("INSERT INTO pc_sessions(token_hash,account_id,expires_at) VALUES(UNHEX(SHA2(?,256)),?,UTC_TIMESTAMP(6)+INTERVAL 30 DAY)")
        .bind(&token).bind(account).execute(pool).await?;
    Ok(token)
}

pub async fn resume(
    pool: &MySqlPool,
    username: &str,
    token: &str,
) -> Result<Option<(u32, String)>> {
    if !valid_token(token) {
        return Ok(None);
    }
    let mut tx = pool.begin().await?;
    let identity = sqlx::query_as("SELECT a.id,a.username FROM pc_sessions s JOIN pc_accounts a ON a.id=s.account_id
        WHERE s.token_hash=UNHEX(SHA2(?,256)) AND a.username=? AND s.expires_at>UTC_TIMESTAMP(6) FOR UPDATE")
        .bind(token).bind(username).fetch_optional(&mut *tx).await?;
    if identity.is_some() {
        sqlx::query("UPDATE pc_sessions SET expires_at=UTC_TIMESTAMP(6)+INTERVAL 30 DAY WHERE token_hash=UNHEX(SHA2(?,256))")
        .bind(token).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(identity)
}

pub async fn revoke(pool: &MySqlPool, token: &str) -> Result<()> {
    sqlx::query("DELETE FROM pc_sessions WHERE token_hash=UNHEX(SHA2(?,256))")
        .bind(token)
        .execute(pool)
        .await?;
    Ok(())
}
