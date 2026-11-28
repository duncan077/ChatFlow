use crate::{direct::Line, hub::Peer};
use anyhow::{Context, Result, ensure};
use sqlx::MySqlPool;

pub async fn list(pool: &MySqlPool, peer: &Peer) -> Result<()> {
    let friends: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT a.username,a.display_name,a.avatar_url FROM pc_friends f
         JOIN pc_accounts a ON a.id=f.friend_id WHERE f.owner_id=?
         ORDER BY COALESCE(a.display_name,a.username),a.username",
    )
    .bind(peer.account)
    .fetch_all(pool)
    .await?;
    let event = serde_json::json!({"type":"friends","friends":friends});
    peer.deliver(rmp_serde::to_vec_named(&event)?.into());
    Ok(())
}

pub async fn set(
    pool: &MySqlPool,
    peer: &Peer,
    line: &Line,
    username: &str,
    added: bool,
) -> Result<()> {
    let target: u32 = sqlx::query_scalar("SELECT id FROM pc_accounts WHERE username=?")
        .bind(username.trim())
        .fetch_optional(pool)
        .await?
        .context("Usuario desconocido.")?;
    ensure!(target != peer.account, "Elegí otra cuenta.");
    let sql = if added {
        "INSERT INTO pc_friends(owner_id,friend_id) VALUES(?,?)
         ON DUPLICATE KEY UPDATE friend_id=VALUES(friend_id)"
    } else {
        "DELETE FROM pc_friends WHERE owner_id=? AND friend_id=?"
    };
    sqlx::query(sql)
        .bind(peer.account)
        .bind(target)
        .execute(pool)
        .await?;
    line.friends_changed(peer.account);
    Ok(())
}
