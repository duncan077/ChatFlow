use crate::{
    hub::{Peer, Subscription},
    protocol::{Command, perms},
    roles,
};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use sqlx::MySqlPool;
use std::collections::HashSet;
use std::sync::atomic::Ordering;

fn room_name(raw: &str) -> Result<&str> {
    let name = raw.trim();
    ensure!(
        (1..=80).contains(&name.chars().count())
            && !name.chars().any(char::is_control)
            && !name.to_lowercase().starts_with("dm:"),
        "Nombre de canal inválido."
    );
    Ok(name)
}

pub async fn create(
    pool: &MySqlPool,
    account: u32,
    name: &str,
    voice_channel: bool,
    description: &str,
    audio_enabled: bool,
    video_enabled: bool,
    allowed_roles: &[u32],
) -> Result<u32> {
    let ctx = roles::account_context(pool, account).await?;
    ensure!(
        ctx.has(perms::MANAGE_CHANNELS),
        "No tenés permiso para crear canales."
    );
    let desc = description.trim();
    ensure!(
        desc.chars().count() <= 240 && !desc.chars().any(char::is_control),
        "La descripción debe tener hasta 240 caracteres."
    );
    let audio = audio_enabled || !voice_channel;
    let video = video_enabled || !voice_channel;
    let mut tx = pool.begin().await?;
    let id = sqlx::query(
        "INSERT INTO pc_rooms(name,public,voice_channel,description,audio_enabled,video_enabled)
         VALUES (?,TRUE,?,?,?,?)",
    )
    .bind(room_name(name)?)
    .bind(voice_channel)
    .bind(desc)
    .bind(audio)
    .bind(video)
    .execute(&mut *tx)
    .await?
    .last_insert_id();
    sqlx::query("INSERT INTO pc_members(account_id,room_id) SELECT id,? FROM pc_accounts")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if !allowed_roles.is_empty() {
        let default_role: Option<u32> =
            sqlx::query_scalar("SELECT id FROM pc_roles WHERE is_default ORDER BY id LIMIT 1")
                .fetch_optional(&mut *tx)
                .await?;
        let mut seen = HashSet::new();
        let mut selected = Vec::new();
        for &rid in allowed_roles {
            if !seen.insert(rid) || Some(rid) == default_role {
                continue;
            }
            let exists: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pc_roles WHERE id = ?)")
                    .bind(rid)
                    .fetch_one(&mut *tx)
                    .await?;
            ensure!(exists, "Rol inválido.");
            selected.push(rid);
        }
        if !selected.is_empty() {
            if let Some(def_id) = default_role {
                sqlx::query(
                    "INSERT INTO pc_room_role_overrides(room_id, role_id, allow_mask, deny_mask)
                     VALUES (?, ?, 0, ?)",
                )
                .bind(id)
                .bind(def_id)
                .bind(perms::VIEW_CHANNEL)
                .execute(&mut *tx)
                .await?;
            }
            for rid in selected {
                sqlx::query(
                    "INSERT INTO pc_room_role_overrides(room_id, role_id, allow_mask, deny_mask)
                     VALUES (?, ?, ?, 0)
                     ON DUPLICATE KEY UPDATE allow_mask = VALUES(allow_mask), deny_mask = 0",
                )
                .bind(id)
                .bind(rid)
                .bind(perms::VIEW_CHANNEL)
                .execute(&mut *tx)
                .await?;
            }
        }
    }
    tx.commit().await?;
    Ok(u32::try_from(id)?)
}

pub async fn move_member(
    pool: &MySqlPool,
    sub: &Subscription,
    actor: &Peer,
    room: u32,
    name: &str,
    destination: Option<u32>,
) -> Result<u32> {
    let channel = sub.access(&room).context("Sin acceso al canal.")?;
    let _order = channel.order.lock().await;
    let target: u32 = sqlx::query_scalar("SELECT id FROM pc_accounts WHERE username=?")
        .bind(name.trim())
        .fetch_optional(pool)
        .await?
        .context("Usuario desconocido.")?;
    ensure!(
        roles::can_moderate_target(pool, actor.account, target, perms::MODERATE_MEMBERS).await?,
        "Permisos insuficientes."
    );
    let source_voice = channel.voice.load(Ordering::Acquire);
    if let Some(id) = destination {
        let dest = sub.access(&id).context("Destino inválido.")?;
        ensure!(
            id != room && dest.voice.load(Ordering::Acquire) == source_voice,
            "Destino inválido."
        );
    }
    let mut tx = pool.begin().await?;
    let removed=sqlx::query("DELETE s FROM pc_members s JOIN pc_rooms r ON r.id=s.room_id WHERE r.public AND NOT r.archived AND s.room_id=? AND s.account_id=?")
        .bind(room).bind(target).execute(&mut *tx).await?;
    ensure!(
        removed.rows_affected() == 1,
        "El usuario debe pertenecer al canal público."
    );
    if let Some(id) = destination {
        let valid_dest: bool = sqlx::query_scalar(
            "SELECT public AND NOT archived AND voice_channel=? FROM pc_rooms WHERE id=? FOR UPDATE",
        )
        .bind(source_voice)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        ensure!(valid_dest, "El destino debe ser un canal público activo del mismo tipo.");
        sqlx::query(
            "INSERT INTO pc_members(account_id,room_id,last_read)
             VALUES(?,?,COALESCE((SELECT MAX(m.id) FROM pc_messages m WHERE m.room_id=?),0))
             ON DUPLICATE KEY UPDATE room_id=VALUES(room_id)",
        )
        .bind(target)
        .bind(id)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    channel.remove_account(
        target,
        rmp_serde::to_vec_named(
            &json!({"type":"room_removed","room":room,"destination":destination}),
        )?
        .into(),
    );
    if let Some(call) = channel.call.lock().await.upgrade() {
        call.close(Some(target));
    }
    actor.deliver(
        rmp_serde::to_vec_named(&json!({"type":"admin_done","detail":"Membresía actualizada."}))?
            .into(),
    );
    Ok(target)
}

pub async fn handle(
    pool: &MySqlPool,
    sub: &Subscription,
    peer: &Peer,
    cmd: &Command,
) -> Result<()> {
    match cmd {
        Command::Members { room } => {
            if let Some(id) = room {
                ensure!(sub.access(id).is_some(), "Sin acceso al canal.");
            }
            let limit: i64 = if room.is_some() { 1000 } else { 500 };
            let rows:Vec<(String,Option<String>,Option<String>,u32)>=sqlx::query_as("SELECT a.username,a.display_name,a.avatar_url,ranks.effective_rank
                FROM pc_accounts a JOIN pc_effective_ranks ranks ON ranks.account_id=a.id WHERE ? IS NULL OR EXISTS(SELECT 1 FROM pc_members s WHERE s.room_id=? AND s.account_id=a.id) ORDER BY a.username LIMIT ?")
                .bind(room).bind(room).bind(limit).fetch_all(pool).await?;
            peer.deliver(
                rmp_serde::to_vec_named(&json!({"type":"members","room":room,"members":rows}))?
                    .into(),
            );
        }
        Command::Avatar { id } => {
            use base64::{Engine, engine::general_purpose::STANDARD};
            let image: Option<Vec<u8>> =
                sqlx::query_scalar("SELECT image FROM pc_profile_photos WHERE photo_id=?")
                    .bind(id)
                    .fetch_optional(pool)
                    .await?;
            peer.deliver(
                rmp_serde::to_vec_named(
                    &json!({"type":"avatar","id":id,"png":image.map(|v|STANDARD.encode(v))}),
                )?
                .into(),
            );
        }
        Command::Profile {
            avatar_png,
            display_name,
            avatar_url,
        } => {
            let name = display_name.trim();
            ensure!(
                name.chars().count() <= 64 && !name.chars().any(char::is_control),
                "Nombre visible inválido."
            );
            let decoded_png = if let Some(raw) = avatar_png {
                ensure!(raw.len() <= 100_000, "La foto es demasiado grande.");
                let raw = raw.clone();
                let bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
                    use base64::{Engine, engine::general_purpose::STANDARD};
                    let bytes = STANDARD.decode(&raw).context("Foto inválida.")?;
                    let limits = png::Limits { bytes: 512 * 1024 };
                    let mut reader =
                        png::Decoder::new_with_limits(std::io::Cursor::new(&bytes), limits)
                            .read_info()
                            .context("PNG inválido.")?;
                    let info = reader.info();
                    ensure!(
                        info.width > 0
                            && info.height > 0
                            && info.width <= 128
                            && info.height <= 128
                            && info.animation_control.is_none(),
                        "Foto de perfil inválida."
                    );
                    let out_len = reader.output_buffer_size().context("Foto inválida.")?;
                    ensure!(out_len <= 512 * 1024, "Foto de perfil inválida.");
                    let mut decoded = vec![0; out_len];
                    reader.next_frame(&mut decoded).context("PNG incompleto.")?;
                    Ok(bytes)
                })
                .await??;
                Some(bytes)
            } else {
                None
            };
            let mut tx = pool.begin().await?;
            let previous: Option<String> =
                sqlx::query_scalar("SELECT avatar_url FROM pc_accounts WHERE id=? FOR UPDATE")
                    .bind(peer.account)
                    .fetch_one(&mut *tx)
                    .await?;
            let avatar_url = if let Some(bytes) = decoded_png {
                let id = uuid::Uuid::new_v4().to_string();
                sqlx::query("INSERT INTO pc_profile_photos(account_id,photo_id,image) VALUES(?,?,?) ON DUPLICATE KEY UPDATE photo_id=VALUES(photo_id),image=VALUES(image)").bind(peer.account).bind(&id).bind(bytes).execute(&mut *tx).await?;
                Some(format!("photo:{id}"))
            } else {
                if let Some(url) = avatar_url {
                    // Remote avatars would let their owner log who views them, and when.
                    ensure!(
                        url.starts_with("photo:") && Some(url) == previous.as_ref(),
                        "El avatar requiere una foto propia."
                    );
                }
                if avatar_url != &previous {
                    sqlx::query("DELETE FROM pc_profile_photos WHERE account_id=?")
                        .bind(peer.account)
                        .execute(&mut *tx)
                        .await?;
                }
                avatar_url.clone()
            };
            sqlx::query("UPDATE pc_accounts SET display_name=NULLIF(?,''),avatar_url=? WHERE id=?")
                .bind(name)
                .bind(&avatar_url)
                .bind(peer.account)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            peer.deliver(
                rmp_serde::to_vec_named(
                    &json!({"type":"profile_saved","profile":[name,avatar_url]}),
                )?
                .into(),
            );
        }
        Command::SetRank { username, rank } => {
            ensure!(*rank <= 2, "Rol inválido.");
            let mut tx = pool.begin().await?;
            let owner: u32 =
                sqlx::query_scalar("SELECT account_id FROM pc_owner WHERE slot=1 FOR UPDATE")
                    .fetch_one(&mut *tx)
                    .await?;
            ensure!(
                owner == peer.account,
                "Solo el propietario puede asignar roles."
            );
            let target: u32 = sqlx::query_scalar("SELECT id FROM pc_accounts WHERE username=?")
                .bind(username.trim())
                .fetch_optional(&mut *tx)
                .await?
                .context("Usuario desconocido.")?;
            ensure!(target != owner, "El rol del propietario es permanente.");
            roles::sync_legacy_rank_roles(&mut tx, target, *rank).await?;
            tx.commit().await?;
            peer.deliver(
                rmp_serde::to_vec_named(&json!({"type":"admin_done","detail":"Rol actualizado."}))?
                    .into(),
            );
        }
        Command::RoomSettings { room, .. }
        | Command::RenameRoom { room, .. }
        | Command::ArchiveRoom { room } => {
            let ch = sub.access(room).context("Sin acceso al canal.")?;
            let ctx = roles::account_context(pool, peer.account).await?;
            ensure!(
                ctx.has(perms::MANAGE_CHANNELS),
                "No tenés permiso para editar canales."
            );
            let _order = ch.order.lock().await;
            let public: bool =
                sqlx::query_scalar("SELECT public AND NOT archived FROM pc_rooms WHERE id=?")
                    .bind(room)
                    .fetch_one(pool)
                    .await?;
            ensure!(public, "Elegí un canal público activo.");
            let event = if let Command::RoomSettings {
                description,
                audio_enabled,
                video_enabled,
                ..
            } = cmd
            {
                ensure!(
                    description.chars().count() <= 240
                        && !description.chars().any(char::is_control),
                    "La descripción debe tener hasta 240 caracteres."
                );
                let audio = *audio_enabled || !ch.voice.load(Ordering::Acquire);
                let video = *video_enabled || !ch.voice.load(Ordering::Acquire);
                sqlx::query(
                    "UPDATE pc_rooms SET description=?,audio_enabled=?,video_enabled=? WHERE id=?",
                )
                .bind(description.trim())
                .bind(audio)
                .bind(video)
                .bind(room)
                .execute(pool)
                .await?;
                ch.media_settings(audio, video);
                if let Some(call) = ch.call.lock().await.upgrade() {
                    call.enforce_media_settings()?;
                }
                json!({"type":"room_settings","room":room,"description":description.trim(),"audio_enabled":audio,"video_enabled":video})
            } else if let Command::RenameRoom { name, .. } = cmd {
                let name = room_name(name)?;
                sqlx::query("UPDATE pc_rooms SET name=? WHERE id=?")
                    .bind(name)
                    .bind(room)
                    .execute(pool)
                    .await?;
                json!({"type":"room_renamed","room":room,"name":name})
            } else {
                sqlx::query(
                    "UPDATE pc_rooms SET archived=TRUE,name=CONCAT('dm:archived:',id) WHERE id=?",
                )
                .bind(room)
                .execute(pool)
                .await?;
                ch.archived.store(true, Ordering::Release);
                if let Some(call) = ch.call.lock().await.upgrade() {
                    call.close(None);
                }
                json!({"type":"room_archived","room":room})
            };
            ch.publish(rmp_serde::to_vec_named(&event)?.into(), None);
        }
        _ => unreachable!(),
    }
    Ok(())
}
