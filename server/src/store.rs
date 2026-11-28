use anyhow::{Context, Result, anyhow, bail};
use sqlx::MySqlPool;
use std::{sync::OnceLock, time::Duration};
use tokio::sync::Semaphore;

use crate::files::Attachment;
use crate::protocol::{ChatMessage, Room};

/// Sign-in outcomes the connection handler treats differently from other errors.
#[derive(Debug)]
pub enum AuthError {
    /// No password slot became free in time. The client may retry.
    Busy,
    /// Too many recent failures for this account and address. The client may retry later.
    Throttled,
    /// Unknown account or wrong password.
    Denied,
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Busy => "Servidor ocupado. Volvé a intentar.",
            Self::Throttled => "Demasiados intentos fallidos. Esperá un momento.",
            Self::Denied => "Credenciales inválidas.",
        })
    }
}

impl std::error::Error for AuthError {}

// Unknown accounts are verified against this hash so they cost the same as a wrong password.
static PLACEHOLDER_HASH: OnceLock<String> = OnceLock::new();

pub async fn authenticate(
    pool: &MySqlPool,
    slots: &Semaphore,
    username: &str,
    password: String,
    register: bool,
) -> Result<(u32, String)> {
    let mode = if register {
        AuthMode::Register
    } else {
        AuthMode::Login
    };
    authenticate_account(pool, slots, username, password, mode).await
}

#[derive(PartialEq)]
enum AuthMode {
    Login,
    Register,
    InitializeOwner,
}

pub async fn initialize_owner(pool: &MySqlPool, username: &str, password: String) -> Result<()> {
    authenticate_account(
        pool,
        &Semaphore::new(1),
        username,
        password,
        AuthMode::InitializeOwner,
    )
    .await?;
    Ok(())
}

async fn authenticate_account(
    pool: &MySqlPool,
    slots: &Semaphore,
    username: &str,
    password: String,
    mode: AuthMode,
) -> Result<(u32, String)> {
    anyhow::ensure!(
        (1..=32).contains(&username.len())
            && username
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-'),
        "Usá de 1 a 32 letras, números, guiones o guiones bajos para el usuario."
    );
    anyhow::ensure!((1..=72).contains(&password.len()), "Contraseña inválida.");
    if mode != AuthMode::Login {
        let has_owner: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pc_owner WHERE slot=1)")
                .fetch_one(pool)
                .await?;
        match mode {
            AuthMode::Register if !has_owner => bail!(
                "El administrador debe inicializar el propietario antes de abrir el registro."
            ),
            AuthMode::InitializeOwner if has_owner => bail!("Ya existe un propietario."),
            _ => {}
        }
        anyhow::ensure!(
            password.chars().count() >= 8,
            "La contraseña requiere al menos 8 caracteres."
        );
        let taken: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pc_accounts WHERE username=?)")
                .bind(username)
                .fetch_one(pool)
                .await?;
        anyhow::ensure!(!taken, "Ese usuario ya existe.");
    }
    // A reconnect burst waits its turn. Only a sustained backlog is turned away.
    let _permit = tokio::time::timeout(Duration::from_secs(8), slots.acquire())
        .await
        .map_err(|_| AuthError::Busy)?
        .map_err(|_| AuthError::Busy)?;
    if mode != AuthMode::Login {
        let hash =
            tokio::task::spawn_blocking(move || bcrypt::hash(password, bcrypt::DEFAULT_COST))
                .await??;
        let mut tx = pool.begin().await?;
        let account =
            match sqlx::query("INSERT INTO pc_accounts (username, password_hash) VALUES (?, ?)")
                .bind(username)
                .bind(hash)
                .execute(&mut *tx)
                .await
            {
                Ok(account) => account,
                Err(sqlx::Error::Database(err)) if err.is_unique_violation() => {
                    bail!("Ese usuario ya existe.")
                }
                Err(err) => return Err(err.into()),
            };
        let id = u32::try_from(account.last_insert_id())?;
        if mode == AuthMode::InitializeOwner {
            sqlx::query("INSERT INTO pc_owner (slot, account_id) VALUES (1, ?)")
                .bind(id)
                .execute(&mut *tx)
                .await
                .context("Ya existe un propietario.")?;
        }
        sqlx::query(
            "INSERT INTO pc_members (account_id, room_id, last_read)
            SELECT ?, r.id, COALESCE((SELECT MAX(m.id) FROM pc_messages m WHERE m.room_id=r.id), 0)
            FROM pc_rooms r WHERE r.public AND NOT r.archived",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok((id, username.to_owned()));
    }
    let found: Option<(u32, String, String)> =
        sqlx::query_as("SELECT id, username, password_hash FROM pc_accounts WHERE username=?")
            .bind(username)
            .fetch_optional(pool)
            .await?;
    let stored = found.as_ref().map(|(_, _, hash)| hash.clone());
    let valid = tokio::task::spawn_blocking(move || {
        let placeholder = PLACEHOLDER_HASH.get_or_init(|| {
            bcrypt::hash("privatechat", bcrypt::DEFAULT_COST).expect("bcrypt placeholder")
        });
        bcrypt::verify(password, stored.as_deref().unwrap_or(placeholder))
            .map(|matches| matches && stored.is_some())
    })
    .await??;
    match found {
        Some((id, canonical, _)) if valid => Ok((id, canonical)),
        _ => Err(AuthError::Denied.into()),
    }
}

#[derive(sqlx::FromRow)]
pub struct VoiceProfile {
    pub account: u32,
    pub name: Option<String>,
    pub avatar: Option<String>,
    pub rank: u32,
}
pub async fn voice_profile(pool: &MySqlPool, username: &str) -> Result<VoiceProfile> {
    Ok(sqlx::query_as(
        "SELECT a.id AS account,a.display_name AS name,a.avatar_url AS avatar,
        ranks.effective_rank AS rank FROM pc_accounts a
        JOIN pc_effective_ranks ranks ON ranks.account_id=a.id WHERE a.username=?",
    )
    .bind(username)
    .fetch_one(pool)
    .await?)
}

const ROOM_FIELDS:&str="SELECT r.id, r.history_revision, r.voice_channel, r.description, r.audio_enabled, r.video_enabled, COALESCE(other.username,r.name) AS name, (dm.room_id IS NOT NULL) AS private_chat, s.last_read, reader.last_read AS peer_read,
        CAST(COALESCE((SELECT MAX(m.id) FROM pc_messages m WHERE m.room_id=r.id),0) AS UNSIGNED) AS latest,
        (SELECT COUNT(*) FROM pc_messages m WHERE m.room_id=r.id AND NOT m.deleted AND m.id>s.last_read AND m.author_id<>s.account_id) AS unread
        FROM pc_members s JOIN pc_rooms r ON r.id=s.room_id LEFT JOIN pc_private_rooms dm ON dm.room_id=r.id
        LEFT JOIN pc_accounts other ON other.id=IF(s.account_id=dm.first_id,dm.second_id,dm.first_id)
        LEFT JOIN pc_members reader ON reader.room_id=r.id AND reader.account_id=other.id
        WHERE s.account_id=? AND NOT r.archived";

pub async fn rooms(pool: &MySqlPool, account: u32) -> Result<Vec<Room>> {
    let ctx = crate::roles::account_context(pool, account).await?;
    let perm_map = crate::roles::all_room_permissions(pool, &ctx).await?;
    let mut list: Vec<Room> = sqlx::query_as(&format!("{ROOM_FIELDS} ORDER BY r.id"))
        .bind(account)
        .fetch_all(pool)
        .await?;
    list.retain_mut(|r| {
        let mask = perm_map.get(&r.id).copied().unwrap_or(0);
        if !r.private_chat && (mask & crate::protocol::perms::VIEW_CHANNEL) == 0 {
            return false;
        }
        r.permissions = mask;
        true
    });
    Ok(list)
}

pub async fn room(pool: &MySqlPool, account: u32, id: u32) -> Result<Option<Room>> {
    let Some(mut r): Option<Room> = sqlx::query_as(&format!("{ROOM_FIELDS} AND r.id=?"))
        .bind(account)
        .bind(id)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(None);
    };
    let mask = crate::roles::room_permissions(pool, account, id).await?;
    if !r.private_chat && (mask & crate::protocol::perms::VIEW_CHANNEL) == 0 {
        return Ok(None);
    }
    r.permissions = mask;
    Ok(Some(r))
}

const MAX_PAGE_BYTES: usize = 1024 * 1024;

fn message_bytes(m: &ChatMessage) -> usize {
    256 + m.username.len()
        + m.body.len()
        + m.reactions.as_ref().map_or(0, String::len)
        + m.extra_files.as_ref().map_or(0, String::len)
        + m.filename.as_ref().map_or(0, String::len)
        + m.request_id.len()
}

fn cap_page(messages: &mut Vec<ChatMessage>) {
    let mut total = 0usize;
    let mut keep = 0usize;
    for m in messages.iter() {
        let size = message_bytes(m);
        if keep > 0 && total + size > MAX_PAGE_BYTES {
            break;
        }
        total += size;
        keep += 1;
    }
    messages.truncate(keep);
}

const MESSAGE_FIELDS: &str = "SELECT m.id, m.room_id AS room, m.author_id, a.username, m.body,
    CAST(UNIX_TIMESTAMP(m.sent_at)*1000 AS SIGNED) AS sent_ms, m.request_id
    , m.reply_to, m.edited, m.deleted, f.asset_id AS sticker, f.name AS filename, COALESCE(f.transfer_size,f.size) AS filesize,
    (SELECT CAST(JSON_ARRAYAGG(JSON_ARRAY(x.name,x.size) ORDER BY x.position) AS CHAR CHARACTER SET utf8mb4) FROM pc_extra_files x WHERE x.message_id=m.id) AS extra_files,
    (SELECT CAST(JSON_ARRAYAGG(JSON_ARRAY(rx.account_id, rx.emoji)) AS CHAR CHARACTER SET utf8mb4) FROM pc_reactions rx WHERE rx.message_id=m.id) AS reactions
    FROM pc_messages m JOIN pc_accounts a ON a.id=m.author_id LEFT JOIN pc_files f ON f.message_id=m.id";

pub async fn history(
    pool: &MySqlPool,
    room: u32,
    before: Option<u32>,
    after: Option<u32>,
) -> Result<Vec<ChatMessage>> {
    if let Some(after) = after {
        anyhow::ensure!(before.is_none(), "Elegí una sola dirección de historial.");
        let mut messages = sqlx::query_as(&format!(
            "{MESSAGE_FIELDS} WHERE m.room_id=? AND m.id>? ORDER BY m.id LIMIT 50"
        ))
        .bind(room)
        .bind(after)
        .fetch_all(pool)
        .await?;
        cap_page(&mut messages);
        return Ok(messages);
    }
    let query =
        format!("{MESSAGE_FIELDS} WHERE m.room_id=? AND m.id<=? ORDER BY m.id DESC LIMIT 50");
    let upper = before.map_or(u32::MAX, |id| id.saturating_sub(1));
    let mut messages = sqlx::query_as(&query)
        .bind(room)
        .bind(upper)
        .fetch_all(pool)
        .await?;
    cap_page(&mut messages);
    messages.reverse();
    Ok(messages)
}

pub async fn send(
    pool: &MySqlPool,
    account: u32,
    room: u32,
    request: &str,
    body: &str,
    reply_to: Option<u32>,
    file: Option<Attachment<'_>>,
) -> Result<(ChatMessage, bool)> {
    let room_perms = crate::roles::room_permissions(pool, account, room).await?;
    anyhow::ensure!(
        room_perms & crate::protocol::perms::SEND_MESSAGES != 0,
        "No tenés permiso para escribir en este canal."
    );
    match &file {
        Some(Attachment::Sticker(_)) => anyhow::ensure!(
            room_perms & crate::protocol::perms::USE_STICKERS != 0,
            "No tenés permiso para enviar stickers en este canal."
        ),
        Some(Attachment::Upload(_)) => anyhow::ensure!(
            room_perms & crate::protocol::perms::ATTACH_FILES != 0,
            "No tenés permiso para adjuntar archivos en este canal."
        ),
        None => {}
    }
    let request = uuid::Uuid::parse_str(request)
        .map_err(|_| anyhow!("Identificador de envío inválido."))?
        .to_string();
    let body = body.trim();
    anyhow::ensure!(
        (!body.is_empty() || file.is_some()) && body.chars().count() <= 8000,
        "El mensaje debe tener entre 1 y 8000 caracteres."
    );
    let mut tx = pool.begin().await?;
    if let Some(parent) = reply_to {
        let found: Option<u32> =
            sqlx::query_scalar("SELECT id FROM pc_messages WHERE id=? AND room_id=?")
                .bind(parent)
                .bind(room)
                .fetch_optional(&mut *tx)
                .await?;
        anyhow::ensure!(found.is_some(), "Respuesta fuera de la conversación.");
    }
    let inserted = match sqlx::query(
        "INSERT INTO pc_messages (room_id, author_id, request_id, body, reply_to) VALUES (?,?,?,?,?)",
    )
    .bind(room)
    .bind(account)
    .bind(&request)
    .bind(body)
    .bind(reply_to)
    .execute(&mut *tx)
    .await
    {
        Ok(result) => {
            if let Some(Attachment::Sticker(sticker))=&file{
                let stored=sqlx::query("INSERT INTO pc_files(message_id,name,content,asset_id,transfer_size) SELECT ?,CONCAT(name,'.',SUBSTRING_INDEX(mime,'/',-1)),_binary '',id,OCTET_LENGTH(content) FROM pc_chat_assets WHERE id=? AND listed AND kind='sticker'")
                    .bind(result.last_insert_id()).bind(sticker).execute(&mut *tx).await?;
                anyhow::ensure!(stored.rows_affected()==1,"El sticker ya no está disponible.");
            }else if let Some(Attachment::Upload(parts)) = &file {
                let id=result.last_insert_id();
                for (position,(name,transfer,size)) in parts.iter().enumerate() {
                    if position==0 {
                        sqlx::query("INSERT INTO pc_files(message_id,name,content,transfer,transfer_size) VALUES(?,?,'',?,?)")
                            .bind(id).bind(name).bind(transfer).bind(size).execute(&mut *tx).await?;
                    } else {
                        sqlx::query("INSERT INTO pc_extra_files(message_id,position,name,transfer,size) VALUES(?,?,?,?,?)")
                            .bind(id).bind(position as u8).bind(name).bind(transfer).bind(size).execute(&mut *tx).await?;
                    }
                    sqlx::query("UPDATE pc_file_parts SET message_id=? WHERE transfer=? AND message_id IS NULL").bind(id).bind(transfer).execute(&mut *tx).await?;
                }
            }
            true
        },
        Err(sqlx::Error::Database(err)) if err.is_unique_violation() => false,
        Err(err) => return Err(err.into()),
    };
    let query = format!("{MESSAGE_FIELDS} WHERE m.author_id=? AND m.request_id=?");
    let message: ChatMessage = sqlx::query_as(&query)
        .bind(account)
        .bind(request)
        .fetch_one(&mut *tx)
        .await?;
    anyhow::ensure!(
        message.room == room
            && message.reply_to == reply_to
            && (message.deleted
                || ((message.edited || message.body == body)
                    && match file {
                        Some(Attachment::Sticker(id)) => message.sticker == Some(id),
                        Some(Attachment::Upload(parts)) => {
                            let extra: Vec<(String, u32)> = serde_json::from_str(
                                message.extra_files.as_deref().unwrap_or("[]"),
                            )?;
                            message.sticker.is_none()
                                && message.filename.as_deref() == Some(parts[0].0)
                                && message.filesize == Some(parts[0].2)
                                && extra
                                    .iter()
                                    .map(|(n, s)| (n.as_str(), *s))
                                    .eq(parts.iter().skip(1).map(|p| (p.0, p.2)))
                        }
                        None => message.filename.is_none(),
                    })),
        "El identificador ya corresponde a otro mensaje."
    );
    tx.commit().await?;
    Ok((message, inserted))
}

pub async fn private_room(pool: &MySqlPool, account: u32, name: &str) -> Result<(u32, u32)> {
    let (other, existing): (u32, Option<u32>) = sqlx::query_as(
        "SELECT a.id, dm.room_id FROM pc_accounts a LEFT JOIN pc_private_rooms dm
         ON dm.first_id=LEAST(?,a.id) AND dm.second_id=GREATEST(?,a.id) WHERE a.username=?",
    )
    .bind(account)
    .bind(account)
    .bind(name.trim())
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| anyhow!("Usuario desconocido."))?;
    anyhow::ensure!(other != account, "Elegí otra cuenta.");
    if let Some(room) = existing {
        return Ok((room, other));
    }
    let (a, b) = (account.min(other), account.max(other));
    let mut tx = pool.begin().await?;
    let room = sqlx::query("INSERT INTO pc_rooms (name,public) VALUES (?,FALSE) ON DUPLICATE KEY UPDATE id=LAST_INSERT_ID(id)")
        .bind(format!("dm:{a}:{b}")).execute(&mut *tx).await?.last_insert_id();
    sqlx::query("INSERT INTO pc_private_rooms VALUES (?,?,?) ON DUPLICATE KEY UPDATE room_id=VALUES(room_id)")
        .bind(room).bind(a).bind(b).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO pc_members (account_id,room_id) VALUES (?,?),(?,?) ON DUPLICATE KEY UPDATE room_id=VALUES(room_id)")
        .bind(a).bind(room).bind(b).bind(room).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok((u32::try_from(room)?, other))
}

pub async fn change(
    pool: &MySqlPool,
    room: u32,
    account: u32,
    id: u32,
    cmd: &crate::protocol::Command,
) -> Result<(ChatMessage, u64)> {
    use crate::protocol::Command;
    let room_perms = crate::roles::room_permissions(pool, account, room).await?;
    let mut tx = pool.begin().await?;
    let (author, deleted): (u32, bool) = sqlx::query_as(
        "SELECT author_id,deleted FROM pc_messages WHERE id=? AND room_id=? FOR UPDATE",
    )
    .bind(id)
    .bind(room)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| anyhow!("Mensaje desconocido."))?;
    anyhow::ensure!(!deleted, "El mensaje ya fue eliminado.");
    match cmd {
        Command::Edit { body, .. } => {
            anyhow::ensure!(author == account, "Solo el autor puede editar.");
            anyhow::ensure!(
                room_perms & crate::protocol::perms::SEND_MESSAGES != 0,
                "No tenés permiso para escribir en este canal."
            );
            anyhow::ensure!(
                !body.trim().is_empty() && body.trim().chars().count() <= 8000,
                "Texto inválido."
            );
            sqlx::query("UPDATE pc_messages SET body=?,edited=TRUE WHERE id=?")
                .bind(body.trim())
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        Command::Delete { .. } => {
            if author != account {
                let public: bool = sqlx::query_scalar("SELECT public FROM pc_rooms WHERE id=?")
                    .bind(room)
                    .fetch_one(&mut *tx)
                    .await?;
                let allowed = public
                    && crate::roles::can_moderate_target(
                        pool,
                        account,
                        author,
                        crate::protocol::perms::MODERATE_MESSAGES,
                    )
                    .await?;
                anyhow::ensure!(allowed, "Sin permiso para eliminar este mensaje.");
            }
            sqlx::query("UPDATE pc_messages SET deleted=TRUE,body='' WHERE id=?")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM pc_files WHERE message_id=?")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM pc_reactions WHERE message_id=?")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        Command::React { emoji, enabled, .. } => {
            if *enabled {
                anyhow::ensure!(
                    room_perms & crate::protocol::perms::ADD_REACTIONS != 0,
                    "No tenés permiso para reaccionar en este canal."
                );
            }
            if !["👍", "❤️", "😂", "🎉", "👀", "👎"].contains(&emoji.as_str()) {
                let name = emoji
                    .strip_prefix(':')
                    .and_then(|s| s.strip_suffix(':'))
                    .context("Reacción desconocida.")?;
                anyhow::ensure!(
                    (2..=24).contains(&name.len())
                        && name
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
                    "Reacción desconocida."
                );
                if *enabled {
                    let exists: bool = sqlx::query_scalar(
                        "SELECT EXISTS(SELECT 1 FROM pc_chat_assets WHERE kind='emoji' AND name=? AND listed)",
                    )
                    .bind(name)
                    .fetch_one(&mut *tx)
                    .await?;
                    anyhow::ensure!(exists, "Reacción desconocida.");
                }
            }
            if *enabled {
                let (distinct_emojis, total_reactions, same_emoji, already_mine): (i64, i64, i64, i64) =
                    sqlx::query_as(
                        "SELECT COUNT(DISTINCT emoji), COUNT(*),
                        COALESCE(CAST(SUM(emoji = ?) AS SIGNED), 0),
                        COALESCE(CAST(SUM(account_id = ? AND emoji = ?) AS SIGNED), 0)
                        FROM pc_reactions WHERE message_id=?",
                    )
                    .bind(emoji)
                    .bind(account)
                    .bind(emoji)
                    .bind(id)
                    .fetch_one(&mut *tx)
                    .await?;
                if already_mine == 0 {
                    anyhow::ensure!(
                        total_reactions < 500 && (distinct_emojis < 50 || same_emoji > 0),
                        "Demasiadas reacciones en este mensaje."
                    );
                }
            }
            let q = if *enabled {
                "INSERT INTO pc_reactions (message_id,account_id,emoji) VALUES (?,?,?) ON DUPLICATE KEY UPDATE emoji=VALUES(emoji)"
            } else {
                "DELETE FROM pc_reactions WHERE message_id=? AND account_id=? AND emoji=?"
            };
            sqlx::query(q)
                .bind(id)
                .bind(account)
                .bind(emoji)
                .execute(&mut *tx)
                .await?;
        }
        _ => unreachable!(),
    }
    sqlx::query("UPDATE pc_rooms SET history_revision=history_revision+1 WHERE id=?")
        .bind(room)
        .execute(&mut *tx)
        .await?;
    let message = sqlx::query_as(&format!("{MESSAGE_FIELDS} WHERE m.id=?"))
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    let revision = sqlx::query_scalar("SELECT history_revision FROM pc_rooms WHERE id=?")
        .bind(room)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok((message, revision))
}

pub async fn around(pool: &MySqlPool, room: u32, id: u32) -> Result<Vec<ChatMessage>> {
    let left =
        format!("{MESSAGE_FIELDS} WHERE m.room_id=? AND m.id<=? ORDER BY m.id DESC LIMIT 11");
    let right = format!("{MESSAGE_FIELDS} WHERE m.room_id=? AND m.id>? ORDER BY m.id LIMIT 10");
    let (mut before, mut after) = tokio::try_join!(
        sqlx::query_as::<_, ChatMessage>(&left)
            .bind(room)
            .bind(id)
            .fetch_all(pool),
        sqlx::query_as::<_, ChatMessage>(&right)
            .bind(room)
            .bind(id)
            .fetch_all(pool)
    )?;
    anyhow::ensure!(
        before.first().is_some_and(|m| m.id == id),
        "El mensaje no pertenece a la conversación."
    );
    cap_page(&mut before);
    let used: usize = before.iter().map(message_bytes).sum();
    let mut total = used;
    let mut keep_after = 0usize;
    for m in &after {
        let size = message_bytes(m);
        if total + size > MAX_PAGE_BYTES {
            break;
        }
        total += size;
        keep_after += 1;
    }
    after.truncate(keep_after);
    before.reverse();
    before.extend(after);
    Ok(before)
}

pub async fn search(
    pool: &MySqlPool,
    room: Option<u32>,
    account: u32,
    query: &str,
    before: Option<u32>,
) -> Result<Vec<ChatMessage>> {
    anyhow::ensure!(
        (1..=120).contains(&query.trim().chars().count()),
        "Escribí entre 1 y 120 caracteres."
    );
    let ctx = crate::roles::account_context(pool, account).await?;
    let perm_map = crate::roles::all_room_permissions(pool, &ctx).await?;
    let q = format!(
        "{MESSAGE_FIELDS} JOIN pc_members member ON member.room_id=m.room_id JOIN pc_rooms r ON r.id=m.room_id WHERE member.account_id=? AND NOT r.archived AND (? IS NULL OR m.room_id=?) AND m.id<? AND NOT m.deleted AND LOCATE(?,m.body)>0 ORDER BY m.id DESC LIMIT 50"
    );
    let mut messages: Vec<ChatMessage> = sqlx::query_as(&q)
        .bind(account)
        .bind(room)
        .bind(room)
        .bind(before.map(u64::from).unwrap_or(u64::from(u32::MAX) + 1))
        .bind(query.trim())
        .fetch_all(pool)
        .await?;
    messages.retain(|m| {
        perm_map
            .get(&m.room)
            .is_some_and(|p| *p & crate::protocol::perms::VIEW_CHANNEL != 0)
    });
    cap_page(&mut messages);
    Ok(messages)
}

pub async fn mark_read(
    pool: &MySqlPool,
    account: u32,
    room: u32,
    through: u32,
) -> Result<(u32, i64)> {
    sqlx::query("UPDATE pc_members SET last_read=GREATEST(last_read,?)
        WHERE account_id=? AND room_id=? AND EXISTS (SELECT 1 FROM pc_messages WHERE id=? AND room_id=?)")
        .bind(through).bind(account).bind(room).bind(through).bind(room).execute(pool).await?;
    Ok(sqlx::query_as("SELECT last_read, (SELECT COUNT(*) FROM pc_messages m WHERE m.room_id=s.room_id
        AND NOT m.deleted AND m.id>s.last_read AND m.author_id<>s.account_id) FROM pc_members s WHERE account_id=? AND room_id=?")
        .bind(account).bind(room).fetch_one(pool).await?)
}
