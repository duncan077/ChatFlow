use crate::{
    hub::Peer,
    protocol::perms,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use sqlx::MySqlPool;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug)]
pub struct AccountPerms {
    pub is_owner: bool,
    pub priority: u32,
    pub permissions: u64,
    pub default_role_id: Option<u32>,
    pub assigned_roles: Vec<u32>,
}

impl AccountPerms {
    pub fn effective_rank(&self) -> u32 {
        if self.is_owner {
            return 3;
        }
        let mut rank = 0;
        if self.permissions & (perms::MANAGE_CHANNELS | perms::MANAGE_ROLES) != 0 {
            rank = rank.max(2);
        } else if self.permissions
            & (perms::MODERATE_MEMBERS | perms::MODERATE_MESSAGES | perms::ADD_SOUNDS)
            != 0
        {
            rank = rank.max(1);
        }
        rank
    }

    pub fn has(&self, flag: u64) -> bool {
        self.is_owner || (self.permissions & flag) == flag
    }
}

pub async fn account_context(pool: &MySqlPool, account: u32) -> Result<AccountPerms> {
    let is_owner: bool = sqlx::query_scalar(
        "SELECT (o.account_id IS NOT NULL)
         FROM pc_accounts a
         LEFT JOIN pc_owner o ON o.account_id = a.id
         WHERE a.id = ?",
    )
    .bind(account)
    .fetch_one(pool)
    .await?;

    let default_role: Option<(u32, u64)> = sqlx::query_as(
        "SELECT id, permissions FROM pc_roles WHERE is_default ORDER BY id LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;

    let assigned: Vec<(u32, u32, u64)> = sqlx::query_as(
        "SELECT r.id, r.priority, r.permissions
         FROM pc_account_roles ar
         JOIN pc_roles r ON r.id = ar.role_id
         WHERE ar.account_id = ?",
    )
    .bind(account)
    .fetch_all(pool)
    .await?;

    if is_owner {
        return Ok(AccountPerms {
            is_owner: true,
            priority: u32::MAX,
            permissions: perms::ALL,
            default_role_id: default_role.map(|(id, _)| id),
            assigned_roles: assigned.into_iter().map(|(id, _, _)| id).collect(),
        });
    }

    let mut base_perms = default_role.map_or(perms::DEFAULT_MEMBER, |(_, p)| p);
    let mut priority = 0;
    let mut assigned_roles = Vec::with_capacity(assigned.len());
    for (id, prio, p) in assigned {
        assigned_roles.push(id);
        base_perms |= p;
        priority = priority.max(prio);
    }

    Ok(AccountPerms {
        is_owner: false,
        priority,
        permissions: base_perms & perms::ALL,
        default_role_id: default_role.map(|(id, _)| id),
        assigned_roles,
    })
}

fn resolve_room_mask(
    ctx: &AccountPerms,
    overrides: &[(u32, u64, u64)],
) -> u64 {
    if ctx.is_owner {
        return perms::ALL;
    }
    let mut mask = ctx.permissions;
    if let Some(def_id) = ctx.default_role_id {
        for &(role_id, allow, deny) in overrides {
            if role_id == def_id {
                mask = (mask & !(deny & perms::CHANNEL_SCOPED)) | (allow & perms::CHANNEL_SCOPED);
            }
        }
    }
    if !ctx.assigned_roles.is_empty() {
        let mut assigned_allow = 0u64;
        let mut assigned_deny = 0u64;
        for &(role_id, allow, deny) in overrides {
            if ctx.assigned_roles.contains(&role_id) {
                assigned_allow |= allow & perms::CHANNEL_SCOPED;
                assigned_deny |= deny & perms::CHANNEL_SCOPED;
            }
        }
        mask = (mask & !assigned_deny) | assigned_allow;
    }
    mask & perms::ALL
}

pub async fn room_permissions(pool: &MySqlPool, account: u32, room_id: u32) -> Result<u64> {
    let ctx = account_context(pool, account).await?;
    let is_dm: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pc_private_rooms WHERE room_id = ?)",
    )
    .bind(room_id)
    .fetch_one(pool)
    .await?;
    if is_dm {
        return Ok(if ctx.is_owner {
            perms::ALL
        } else {
            perms::DEFAULT_MEMBER | ctx.permissions
        });
    }
    if ctx.is_owner {
        return Ok(perms::ALL);
    }
    let overrides: Vec<(u32, u64, u64)> = sqlx::query_as(
        "SELECT role_id, allow_mask, deny_mask FROM pc_room_role_overrides WHERE room_id = ?",
    )
    .bind(room_id)
    .fetch_all(pool)
    .await?;
    Ok(resolve_room_mask(&ctx, &overrides))
}

pub async fn all_room_permissions(
    pool: &MySqlPool,
    ctx: &AccountPerms,
) -> Result<HashMap<u32, u64>> {
    let rooms: Vec<(u32, bool)> = sqlx::query_as(
        "SELECT r.id, (dm.room_id IS NOT NULL)
         FROM pc_rooms r
         LEFT JOIN pc_private_rooms dm ON dm.room_id = r.id
         WHERE NOT r.archived",
    )
    .fetch_all(pool)
    .await?;

    let mut by_room: HashMap<u32, Vec<(u32, u64, u64)>> = HashMap::new();
    if !ctx.is_owner {
        let rows: Vec<(u32, u32, u64, u64)> = sqlx::query_as(
            "SELECT o.room_id, o.role_id, o.allow_mask, o.deny_mask
             FROM pc_room_role_overrides o
             JOIN pc_rooms r ON r.id = o.room_id
             WHERE NOT r.archived",
        )
        .fetch_all(pool)
        .await?;
        for (room_id, role_id, allow, deny) in rows {
            by_room.entry(room_id).or_default().push((role_id, allow, deny));
        }
    }

    let mut result = HashMap::with_capacity(rooms.len());
    for (room_id, is_dm) in rooms {
        let mask = if is_dm {
            if ctx.is_owner {
                perms::ALL
            } else {
                perms::DEFAULT_MEMBER | ctx.permissions
            }
        } else if ctx.is_owner {
            perms::ALL
        } else {
            resolve_room_mask(ctx, by_room.get(&room_id).map_or(&[], Vec::as_slice))
        };
        result.insert(room_id, mask);
    }
    Ok(result)
}

pub async fn can_moderate_target(
    pool: &MySqlPool,
    actor: u32,
    target: u32,
    required_perm: u64,
) -> Result<bool> {
    if actor == target {
        return Ok(false);
    }
    let (a, t) = tokio::try_join!(account_context(pool, actor), account_context(pool, target))?;
    if !a.has(required_perm) {
        return Ok(false);
    }
    if t.is_owner {
        return Ok(false);
    }
    if a.is_owner {
        return Ok(true);
    }
    Ok(a.priority > t.priority)
}

fn validate_role_name(raw: &str) -> Result<&str> {
    let name = raw.trim();
    ensure!(
        (1..=40).contains(&name.chars().count()) && !name.chars().any(char::is_control),
        "Nombre de rol inválido."
    );
    Ok(name)
}

fn validate_color(raw: &str) -> Result<String> {
    let color = raw.trim();
    if color.is_empty() {
        return Ok(String::new());
    }
    ensure!(
        color.len() == 7
            && color.starts_with('#')
            && color.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit),
        "Color inválido."
    );
    Ok(color.to_ascii_lowercase())
}

pub async fn list_state(pool: &MySqlPool, peer: &Peer) -> Result<()> {
    let ctx = account_context(pool, peer.account).await?;
    let can_manage = ctx.has(perms::MANAGE_ROLES) || ctx.has(perms::MANAGE_CHANNELS);
    ensure!(can_manage, "Permisos insuficientes.");

    let roles: Vec<(u32, String, String, u32, u64, bool)> = sqlx::query_as(
        "SELECT id, name, color, priority, permissions, is_default
         FROM pc_roles
         ORDER BY is_default DESC, priority DESC, id ASC",
    )
    .fetch_all(pool)
    .await?;

    let mut overrides: Vec<(u32, u32, u64, u64)> = sqlx::query_as(
        "SELECT o.room_id, o.role_id, o.allow_mask, o.deny_mask
         FROM pc_room_role_overrides o
         JOIN pc_rooms r ON r.id = o.room_id
         WHERE r.public AND NOT r.archived",
    )
    .fetch_all(pool)
    .await?;

    let mut channels: Vec<(u32, String, bool, String, bool, bool)> = sqlx::query_as(
        "SELECT id, name, voice_channel, description, audio_enabled, video_enabled
         FROM pc_rooms
         WHERE public AND NOT archived
         ORDER BY voice_channel ASC, id ASC",
    )
    .fetch_all(pool)
    .await?;

    if !ctx.is_owner {
        let visible: HashSet<_> = crate::store::rooms(pool, peer.account)
            .await?
            .into_iter()
            .map(|room| room.id)
            .collect();
        channels.retain(|channel| visible.contains(&channel.0));
        overrides.retain(|rule| visible.contains(&rule.0));
    }

    let accounts: Vec<(u32, String, Option<String>, Option<String>, bool, u32)> = sqlx::query_as(
        "SELECT a.id, a.username, a.display_name, a.avatar_url, (o.account_id IS NOT NULL),
                ranks.effective_rank
         FROM pc_accounts a
         JOIN pc_effective_ranks ranks ON ranks.account_id=a.id
         LEFT JOIN pc_owner o ON o.account_id = a.id
         ORDER BY a.username
         LIMIT 500",
    )
    .fetch_all(pool)
    .await?;

    let assignments: Vec<(u32, u32)> =
        sqlx::query_as("SELECT account_id, role_id FROM pc_account_roles")
            .fetch_all(pool)
            .await?;
    let mut roles_by_account: HashMap<u32, Vec<u32>> = HashMap::new();
    for (acc, role_id) in assignments {
        roles_by_account.entry(acc).or_default().push(role_id);
    }

    let role_json: Vec<_> = roles
        .into_iter()
        .map(|(id, name, color, priority, permissions, is_default)| {
            json!({
                "id": id,
                "name": name,
                "color": color,
                "priority": priority,
                "permissions": permissions,
                "is_default": is_default,
            })
        })
        .collect();

    let override_json: Vec<_> = overrides
        .into_iter()
        .map(|(room, role, allow, deny)| {
            json!({"room": room, "role": role, "allow": allow, "deny": deny})
        })
        .collect();

    let channel_json: Vec<_> = channels
        .into_iter()
        .map(|(id, name, voice_channel, description, audio_enabled, video_enabled)| {
            json!({
                "id": id,
                "name": name,
                "voice_channel": voice_channel,
                "description": description,
                "audio_enabled": audio_enabled,
                "video_enabled": video_enabled,
            })
        })
        .collect();

    let account_json: Vec<_> = accounts
        .into_iter()
        .map(|(id, username, display_name, avatar_url, is_owner, rank)| {
            let role_ids = roles_by_account.remove(&id).unwrap_or_default();
            json!({
                "id": id,
                "username": username,
                "display_name": display_name,
                "avatar_url": avatar_url,
                "is_owner": is_owner,
                "rank": rank,
                "roles": role_ids,
            })
        })
        .collect();

    peer.deliver(
        rmp_serde::to_vec_named(&json!({
            "type": "roles_state",
            "my_permissions": ctx.permissions,
            "my_priority": ctx.priority,
            "is_owner": ctx.is_owner,
            "roles": role_json,
            "overrides": override_json,
            "channels": channel_json,
            "accounts": account_json,
        }))?
        .into(),
    );
    Ok(())
}

pub async fn save_role(
    pool: &MySqlPool,
    peer: &Peer,
    id: Option<u32>,
    name: &str,
    color: &str,
    priority: u32,
    permissions: u64,
) -> Result<u32> {
    let ctx = account_context(pool, peer.account).await?;
    ensure!(ctx.has(perms::MANAGE_ROLES), "Permisos insuficientes.");
    let name = validate_role_name(name)?;
    let color = validate_color(color)?;
    let priority = priority.min(999);
    let clean_perms = permissions & perms::ALL;
    if !ctx.is_owner {
        ensure!(
            priority < ctx.priority,
            "La prioridad debe ser menor que la de tu rol."
        );
        ensure!(
            (clean_perms & !ctx.permissions) == 0,
            "No podés otorgar permisos que tu cuenta no tiene."
        );
    }

    let saved_id = if let Some(role_id) = id {
        let (existing_priority, is_default): (u32, bool) =
            sqlx::query_as("SELECT priority, is_default FROM pc_roles WHERE id = ?")
                .bind(role_id)
                .fetch_optional(pool)
                .await?
                .context("Rol inexistente.")?;
        if !ctx.is_owner && !is_default {
            ensure!(
                existing_priority < ctx.priority,
                "No podés editar un rol de rango igual o superior."
            );
        }
        let next_priority = if is_default { 0 } else { priority };
        match sqlx::query(
            "UPDATE pc_roles SET name = ?, color = ?, priority = ?, permissions = ? WHERE id = ?",
        )
        .bind(name)
        .bind(&color)
        .bind(next_priority)
        .bind(clean_perms)
        .bind(role_id)
        .execute(pool)
        .await
        {
            Ok(_) => role_id,
            Err(sqlx::Error::Database(err)) if err.is_unique_violation() => {
                bail!("Ya existe un rol con ese nombre.")
            }
            Err(err) => return Err(err.into()),
        }
    } else {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pc_roles")
            .fetch_one(pool)
            .await?;
        ensure!(count < 64, "Se alcanzó el máximo de roles del servidor.");
        match sqlx::query(
            "INSERT INTO pc_roles (name, color, priority, permissions, is_default) VALUES (?, ?, ?, ?, FALSE)",
        )
        .bind(name)
        .bind(&color)
        .bind(priority)
        .bind(clean_perms)
        .execute(pool)
        .await
        {
            Ok(res) => u32::try_from(res.last_insert_id())?,
            Err(sqlx::Error::Database(err)) if err.is_unique_violation() => {
                bail!("Ya existe un rol con ese nombre.")
            }
            Err(err) => return Err(err.into()),
        }
    };

    peer.deliver(
        rmp_serde::to_vec_named(&json!({"type":"admin_done","detail":"Rol guardado."}))?.into(),
    );
    Ok(saved_id)
}

pub async fn delete_role(pool: &MySqlPool, peer: &Peer, id: u32) -> Result<()> {
    let ctx = account_context(pool, peer.account).await?;
    ensure!(ctx.has(perms::MANAGE_ROLES), "Permisos insuficientes.");
    let (priority, is_default): (u32, bool) =
        sqlx::query_as("SELECT priority, is_default FROM pc_roles WHERE id = ?")
            .bind(id)
            .fetch_optional(pool)
            .await?
            .context("Rol inexistente.")?;
    ensure!(!is_default, "El rol predeterminado no se puede eliminar.");
    if !ctx.is_owner {
        ensure!(
            priority < ctx.priority,
            "No podés eliminar un rol de rango igual o superior."
        );
        let restrictions: Vec<(u32, u64, bool)> = sqlx::query_as(
            "SELECT o.room_id,o.deny_mask,EXISTS(SELECT 1 FROM pc_members m
             WHERE m.account_id=? AND m.room_id=o.room_id)
             FROM pc_room_role_overrides o JOIN pc_rooms r ON r.id=o.room_id
             WHERE o.role_id=? AND o.deny_mask<>0 AND NOT r.archived",
        )
        .bind(peer.account)
        .bind(id)
        .fetch_all(pool)
        .await?;
        for (room, deny, member) in restrictions {
            ensure!(member, "Sin acceso al canal.");
            check_override_grant(
                room_permissions(pool, peer.account, room).await?,
                0,
                deny,
                0,
                0,
            )?;
        }
    }
    sqlx::query("DELETE FROM pc_roles WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    peer.deliver(
        rmp_serde::to_vec_named(&json!({"type":"admin_done","detail":"Rol eliminado."}))?.into(),
    );
    Ok(())
}

fn check_override_grant(
    effective: u64,
    old_allow: u64,
    old_deny: u64,
    allow: u64,
    deny: u64,
) -> Result<()> {
    ensure!(effective & perms::VIEW_CHANNEL != 0, "Sin acceso al canal.");
    let newly_granted = (allow & !old_allow) | (old_deny & !deny);
    ensure!(
        newly_granted & !effective == 0,
        "No podés otorgar permisos que no tenés en el canal."
    );
    Ok(())
}

pub async fn set_override(
    pool: &MySqlPool,
    peer: &Peer,
    room: u32,
    role: u32,
    allow: u64,
    deny: u64,
) -> Result<()> {
    let ctx = account_context(pool, peer.account).await?;
    ensure!(
        ctx.has(perms::MANAGE_ROLES) || ctx.has(perms::MANAGE_CHANNELS),
        "Permisos insuficientes."
    );
    let public_active: bool =
        sqlx::query_scalar("SELECT public AND NOT archived FROM pc_rooms WHERE id = ?")
            .bind(room)
            .fetch_optional(pool)
            .await?
            .unwrap_or(false);
    ensure!(public_active, "Elegí un canal público activo.");
    let (role_priority, is_default): (u32, bool) =
        sqlx::query_as("SELECT priority, is_default FROM pc_roles WHERE id = ?")
            .bind(role)
            .fetch_optional(pool)
            .await?
            .context("Rol inexistente.")?;
    if !ctx.is_owner && !is_default {
        ensure!(
            role_priority < ctx.priority,
            "No podés modificar permisos de un rol igual o superior."
        );
    }
    let clean_allow = allow & perms::CHANNEL_SCOPED;
    let clean_deny = (deny & perms::CHANNEL_SCOPED) & !clean_allow;
    if !ctx.is_owner {
        let member: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pc_members WHERE account_id=? AND room_id=?)",
        )
        .bind(peer.account)
        .bind(room)
        .fetch_one(pool)
        .await?;
        ensure!(member, "Sin acceso al canal.");
        let overrides: Vec<(u32, u64, u64)> = sqlx::query_as(
            "SELECT role_id, allow_mask, deny_mask FROM pc_room_role_overrides WHERE room_id=?",
        )
        .bind(room)
        .fetch_all(pool)
        .await?;
        let effective = resolve_room_mask(&ctx, &overrides);
        let (_, old_allow, old_deny) = overrides
            .into_iter()
            .find(|(id, _, _)| *id == role)
            .unwrap_or_default();
        check_override_grant(effective, old_allow, old_deny, clean_allow, clean_deny)?;
    }
    if clean_allow == 0 && clean_deny == 0 {
        sqlx::query("DELETE FROM pc_room_role_overrides WHERE room_id = ? AND role_id = ?")
            .bind(room)
            .bind(role)
            .execute(pool)
            .await?;
    } else {
        sqlx::query(
            "INSERT INTO pc_room_role_overrides (room_id, role_id, allow_mask, deny_mask)
             VALUES (?, ?, ?, ?)
             ON DUPLICATE KEY UPDATE allow_mask = VALUES(allow_mask), deny_mask = VALUES(deny_mask)",
        )
        .bind(room)
        .bind(role)
        .bind(clean_allow)
        .bind(clean_deny)
        .execute(pool)
        .await?;
    }
    peer.deliver(
        rmp_serde::to_vec_named(&json!({"type":"admin_done","detail":"Permisos del canal guardados."}))?
            .into(),
    );
    Ok(())
}

pub async fn set_account_roles(
    pool: &MySqlPool,
    peer: &Peer,
    username: &str,
    role_ids: &[u32],
) -> Result<u32> {
    let ctx = account_context(pool, peer.account).await?;
    ensure!(ctx.has(perms::MANAGE_ROLES), "Permisos insuficientes.");

    let target: u32 = sqlx::query_scalar("SELECT id FROM pc_accounts WHERE username = ?")
        .bind(username.trim())
        .fetch_optional(pool)
        .await?
        .context("Usuario desconocido.")?;
    let target_ctx = account_context(pool, target).await?;
    ensure!(!target_ctx.is_owner, "Los roles del propietario son permanentes.");
    if !ctx.is_owner {
        ensure!(
            ctx.priority > target_ctx.priority,
            "No podés modificar los roles de una cuenta de rango igual o superior."
        );
    }

    let all_roles: Vec<(u32, u32, u64, bool)> =
        sqlx::query_as("SELECT id, priority, permissions, is_default FROM pc_roles")
            .fetch_all(pool)
            .await?;
    let role_map: HashMap<u32, (u32, u64, bool)> = all_roles
        .into_iter()
        .map(|(id, prio, p, is_def)| (id, (prio, p, is_def)))
        .collect();

    let mut clean_ids: Vec<u32> = Vec::new();
    let mut seen = HashSet::new();
    for &rid in role_ids {
        if !seen.insert(rid) {
            continue;
        }
        let &(prio, p, is_default) = role_map.get(&rid).context("Rol inválido.")?;
        if is_default {
            continue;
        }
        if !ctx.is_owner {
            ensure!(
                prio < ctx.priority,
                "No podés asignar un rol de rango igual o superior."
            );
            if !target_ctx.assigned_roles.contains(&rid) {
                ensure!(
                    ctx.has(p),
                    "No podés otorgar permisos que tu cuenta no tiene."
                );
            }
        }
        clean_ids.push(rid);
    }

    if !ctx.is_owner {
        for &old_rid in &target_ctx.assigned_roles {
            if !seen.contains(&old_rid)
                && let Some(&(prio, _, false)) = role_map.get(&old_rid)
            {
                ensure!(
                    prio < ctx.priority,
                    "No podés quitar un rol de rango igual o superior."
                );
            }
        }
        // A role can also grant access through a channel override, even when its
        // global permission mask is empty. Removing a role can lift a denial.
        let mut proposed = target_ctx.clone();
        proposed.permissions = all_role_permissions(&role_map, &clean_ids, ctx.default_role_id);
        proposed.assigned_roles.clone_from(&clean_ids);
        let rows: Vec<(u32, u32, u64, u64, bool)> = sqlx::query_as(
            "SELECT o.room_id,o.role_id,o.allow_mask,o.deny_mask,
                    EXISTS(SELECT 1 FROM pc_members m WHERE m.room_id=o.room_id AND m.account_id=?)
             FROM pc_room_role_overrides o JOIN pc_rooms r ON r.id=o.room_id
             WHERE r.public AND NOT r.archived ORDER BY o.room_id",
        )
        .bind(peer.account)
        .fetch_all(pool)
        .await?;
        for room in rows.chunk_by(|a, b| a.0 == b.0) {
            let overrides: Vec<_> = room
                .iter()
                .map(|&(_, id, allow, deny, _)| (id, allow, deny))
                .collect();
            let before = resolve_room_mask(&target_ctx, &overrides);
            let after = resolve_room_mask(&proposed, &overrides);
            if after & perms::VIEW_CHANNEL == 0 {
                continue;
            }
            let visible_before = if before & perms::VIEW_CHANNEL == 0 {
                0
            } else {
                before
            };
            let grants = (after & !visible_before) & perms::CHANNEL_SCOPED;
            if grants != 0 {
                let actor_mask = resolve_room_mask(&ctx, &overrides);
                ensure!(
                    room[0].4 && actor_mask & perms::VIEW_CHANNEL != 0 && grants & !actor_mask == 0,
                    "El cambio otorgaría permisos que no tenés en un canal."
                );
            }
        }
    }

    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM pc_account_roles WHERE account_id = ?")
        .bind(target)
        .execute(&mut *tx)
        .await?;
    for rid in &clean_ids {
        sqlx::query("INSERT INTO pc_account_roles (account_id, role_id) VALUES (?, ?)")
            .bind(target)
            .bind(*rid)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;

    peer.deliver(
        rmp_serde::to_vec_named(&json!({"type":"admin_done","detail":"Roles del usuario actualizados."}))?
            .into(),
    );
    Ok(target)
}

fn all_role_permissions(
    roles: &HashMap<u32, (u32, u64, bool)>,
    ids: &[u32],
    default: Option<u32>,
) -> u64 {
    let base = default
        .and_then(|id| roles.get(&id))
        .map_or(perms::DEFAULT_MEMBER, |role| role.1);
    ids.iter()
        .filter_map(|id| roles.get(id))
        .fold(base, |mask, role| mask | role.1)
}

/// Sync built-in Moderador/Administrador roles when legacy SetRank is called.
pub async fn sync_legacy_rank_roles(
    tx: &mut sqlx::Transaction<'_, sqlx::MySql>,
    account: u32,
    rank: u32,
) -> Result<()> {
    sqlx::query(
        "DELETE ar FROM pc_account_roles ar
         JOIN pc_roles r ON r.id = ar.role_id
         WHERE ar.account_id = ? AND r.name IN ('Moderador', 'Administrador')",
    )
    .bind(account)
    .execute(&mut **tx)
    .await?;
    let role_name = match rank {
        1 => Some("Moderador"),
        2 => Some("Administrador"),
        _ => None,
    };
    if let Some(name) = role_name {
        sqlx::query(
            "INSERT IGNORE INTO pc_account_roles (account_id, role_id)
             SELECT ?, id FROM pc_roles WHERE name = ? LIMIT 1",
        )
        .bind(account)
        .bind(name)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member_ctx(base_perms: u64, assigned: Vec<u32>) -> AccountPerms {
        AccountPerms {
            is_owner: false,
            priority: 1,
            permissions: base_perms,
            default_role_id: Some(1),
            assigned_roles: assigned,
        }
    }

    #[test]
    fn role_a_denied_voice_test_while_keeping_chat_access() {
        let ctx = member_ctx(perms::DEFAULT_MEMBER, vec![10]);
        let chat_overrides: Vec<(u32, u64, u64)> = vec![];
        let voice_test_overrides = vec![(10, 0, perms::VIEW_CHANNEL)];
        assert_ne!(resolve_room_mask(&ctx, &chat_overrides) & perms::VIEW_CHANNEL, 0);
        assert_eq!(resolve_room_mask(&ctx, &voice_test_overrides) & perms::VIEW_CHANNEL, 0);
    }

    #[test]
    fn private_channel_denies_default_but_allows_assigned_role() {
        let overrides = vec![
            (1, 0, perms::VIEW_CHANNEL),
            (20, perms::VIEW_CHANNEL, 0),
        ];
        let plain = member_ctx(perms::DEFAULT_MEMBER, vec![]);
        let vip = member_ctx(perms::DEFAULT_MEMBER, vec![20]);
        assert_eq!(resolve_room_mask(&plain, &overrides) & perms::VIEW_CHANNEL, 0);
        assert_ne!(resolve_room_mask(&vip, &overrides) & perms::VIEW_CHANNEL, 0);
    }

    #[test]
    fn readonly_channel_blocks_write_but_keeps_view() {
        let overrides = vec![
            (1, 0, perms::SEND_MESSAGES),
            (30, perms::SEND_MESSAGES, 0),
        ];
        let plain = member_ctx(perms::DEFAULT_MEMBER, vec![]);
        let mod_user = member_ctx(perms::DEFAULT_MOD, vec![30]);
        let plain_mask = resolve_room_mask(&plain, &overrides);
        assert_ne!(plain_mask & perms::VIEW_CHANNEL, 0);
        assert_eq!(plain_mask & perms::SEND_MESSAGES, 0);
        assert_ne!(resolve_room_mask(&mod_user, &overrides) & perms::SEND_MESSAGES, 0);
    }

    #[test]
    fn owner_always_bypasses_all_denies() {
        let owner = AccountPerms {
            is_owner: true,
            priority: u32::MAX,
            permissions: perms::ALL,
            default_role_id: Some(1),
            assigned_roles: vec![10],
        };
        let overrides = vec![(1, 0, perms::CHANNEL_SCOPED), (10, 0, perms::CHANNEL_SCOPED)];
        assert_eq!(resolve_room_mask(&owner, &overrides), perms::ALL);
    }

    #[test]
    fn channel_manager_can_only_delegate_effective_permissions() {
        let view = perms::VIEW_CHANNEL;
        let speak = perms::SPEAK;
        assert!(check_override_grant(0, 0, view, view, 0).is_err());
        assert!(check_override_grant(view, 0, speak, 0, 0).is_err());
        assert!(check_override_grant(view, 0, 0, speak, 0).is_err());
        assert!(check_override_grant(view | speak, 0, speak, speak, 0).is_ok());
    }
}

