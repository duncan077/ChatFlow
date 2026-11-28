use crate::{files::Upload, hub::Peer};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;
use sqlx::MySqlPool;

fn send(peer: &Peer, event: serde_json::Value) -> Result<()> {
    peer.deliver(rmp_serde::to_vec_named(&event)?.into());
    Ok(())
}
pub async fn list(pool: &MySqlPool, peer: &Peer, after: u32) -> Result<()> {
    let rows: Vec<(u32, String, String, u32, String)> = sqlx::query_as(
        "SELECT id,kind,name,owner,mime FROM pc_chat_assets WHERE listed AND id>? ORDER BY id LIMIT 100",
    )
    .bind(after)
    .fetch_all(pool)
    .await?;
    send(peer, json!({"type":"assets","after":after,"assets":rows}))
}
pub async fn data(
    pool: &MySqlPool,
    peer: &Peer,
    id: u32,
    offset: u32,
    request: &str,
) -> Result<()> {
    let (size,chunk):(u64,Vec<u8>)=sqlx::query_as(
        "SELECT CAST(OCTET_LENGTH(content) AS UNSIGNED), SUBSTRING(content,?,196608) FROM pc_chat_assets WHERE listed AND id=? AND OCTET_LENGTH(content)>?")
        .bind(u64::from(offset)+1).bind(id).bind(offset).fetch_optional(pool).await?.context("Imagen no disponible.")?;
    send(
        peer,
        json!({"type":"asset_data","request_id":request,"size":size,"chunk":STANDARD.encode(chunk),"offset":offset}),
    )
}
const MAX_ASSETS_PER_USER: i64 = 64;
const MAX_ASSETS_GLOBAL: i64 = 2000;

fn validate_jpeg(data: &[u8], max_dim: u32) -> Result<()> {
    ensure!(
        data.len() >= 4 && data.starts_with(&[0xff, 0xd8, 0xff]),
        "JPEG inválido."
    );
    let mut i = 2;
    let mut dims = None;
    while i < data.len() {
        while i < data.len() && data[i] != 0xff {
            i += 1;
        }
        while i < data.len() && data[i] == 0xff {
            i += 1;
        }
        if i >= data.len() {
            break;
        }
        let marker = data[i];
        i += 1;
        if marker == 0xd9 || marker == 0xda {
            break;
        }
        if matches!(marker, 0xd0..=0xd8 | 0x01) {
            continue;
        }
        ensure!(i + 2 <= data.len(), "JPEG incompleto.");
        let len = usize::from(u16::from_be_bytes([data[i], data[i + 1]]));
        ensure!(len >= 2 && i + len <= data.len(), "JPEG inválido.");
        if matches!(
            marker,
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf
        ) {
            ensure!(len >= 7, "JPEG inválido.");
            let height = u32::from(u16::from_be_bytes([data[i + 3], data[i + 4]]));
            let width = u32::from(u16::from_be_bytes([data[i + 5], data[i + 6]]));
            dims = Some((width, height));
            break;
        }
        i += len;
    }
    let (width, height) = dims.context("JPEG inválido.")?;
    ensure!(
        width > 0
            && height > 0
            && width <= max_dim
            && height <= max_dim
            && data.windows(2).any(|w| w == [0xff, 0xd9]),
        "JPEG inválido."
    );
    Ok(())
}

fn validate_gif(data: &[u8], max_dim: u32) -> Result<()> {
    ensure!(
        data.len() >= 14 && (data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a")),
        "GIF inválido."
    );
    let width = u32::from(u16::from_le_bytes([data[6], data[7]]));
    let height = u32::from(u16::from_le_bytes([data[8], data[9]]));
    let has_trailer = data
        .iter()
        .rposition(|&b| b != 0)
        .is_some_and(|i| data[i] == 0x3b);
    ensure!(
        width > 0 && height > 0 && width <= max_dim && height <= max_dim && has_trailer,
        "GIF inválido."
    );
    Ok(())
}

fn validate_webp(data: &[u8], max_dim: u32) -> Result<()> {
    ensure!(
        data.len() >= 20 && data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP"),
        "WebP inválido."
    );
    let riff_size = u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize;
    ensure!(
        riff_size >= 12 && riff_size + 8 <= data.len(),
        "WebP inválido."
    );
    let (width, height) = match &data[12..16] {
        b"VP8 " => {
            ensure!(
                data.len() >= 30 && data[23..26] == [0x9d, 0x01, 0x2a],
                "WebP inválido."
            );
            let w = u32::from(u16::from_le_bytes([data[26], data[27]]) & 0x3fff);
            let h = u32::from(u16::from_le_bytes([data[28], data[29]]) & 0x3fff);
            (w, h)
        }
        b"VP8L" => {
            ensure!(data.len() >= 25 && data[20] == 0x2f, "WebP inválido.");
            let bits = u32::from_le_bytes([data[21], data[22], data[23], data[24]]);
            ((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1)
        }
        b"VP8X" => {
            ensure!(data.len() >= 30, "WebP inválido.");
            let w = u32::from_le_bytes([data[24], data[25], data[26], 0]) + 1;
            let h = u32::from_le_bytes([data[27], data[28], data[29], 0]) + 1;
            (w, h)
        }
        _ => anyhow::bail!("WebP inválido."),
    };
    ensure!(
        width > 0 && height > 0 && width <= max_dim && height <= max_dim,
        "WebP inválido."
    );
    Ok(())
}

fn validate_image(data: &[u8], kind: &str) -> Result<&'static str> {
    let (max_dim, max_png_bytes) = if kind == "emoji" {
        (512u32, 2 * 1024 * 1024usize)
    } else {
        (1024u32, 8 * 1024 * 1024usize)
    };
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        let limits = png::Limits {
            bytes: max_png_bytes,
        };
        let mut reader = png::Decoder::new_with_limits(std::io::Cursor::new(data), limits)
            .read_info()
            .context("PNG inválido.")?;
        let info = reader.info();
        ensure!(
            info.width > 0
                && info.height > 0
                && info.width <= max_dim
                && info.height <= max_dim,
            "Dimensiones de PNG inválidas."
        );
        let out_len = reader.output_buffer_size().context("PNG inválido.")?;
        ensure!(out_len <= max_png_bytes, "PNG demasiado grande.");
        let mut decoded = vec![0; out_len];
        reader.next_frame(&mut decoded).context("PNG incompleto.")?;
        Ok("image/png")
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        validate_gif(data, max_dim)?;
        Ok("image/gif")
    } else if data.starts_with(&[0xff, 0xd8, 0xff]) {
        validate_jpeg(data, max_dim)?;
        Ok("image/jpeg")
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        validate_webp(data, max_dim)?;
        Ok("image/webp")
    } else {
        anyhow::bail!("Elegí una imagen PNG, GIF, JPEG o WebP.");
    }
}

pub async fn create(
    pool: &MySqlPool,
    owner: u32,
    upload: &Upload,
    cmd: &crate::protocol::Command,
) -> Result<()> {
    let crate::protocol::Command::CreateAsset {
        room,
        request_id,
        kind,
        name,
        size,
    } = cmd
    else {
        unreachable!()
    };
    let max = match kind.as_str() {
        "emoji" => 256 * 1024,
        "sticker" => 2 * 1024 * 1024,
        _ => anyhow::bail!("Tipo de imagen desconocido."),
    };
    ensure!(
        (2..=24).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
        "Usá entre 2 y 24 letras minúsculas, números o guiones bajos."
    );
    let ctx = crate::roles::account_context(pool, owner).await?;
    ensure!(
        ctx.has(crate::protocol::perms::ADD_ASSETS),
        "No tenés permiso para subir emojis o stickers."
    );
    let rank = ctx.effective_rank();
    let (user_count, total_count): (i64, i64) = sqlx::query_as(
        "SELECT COALESCE(CAST(SUM(owner = ?) AS SIGNED), 0), COUNT(*) FROM pc_chat_assets WHERE listed",
    )
    .bind(owner)
    .fetch_one(pool)
    .await?;
    ensure!(
        total_count < MAX_ASSETS_GLOBAL,
        "Se alcanzó el límite de imágenes del servidor."
    );
    ensure!(
        rank >= 2 || user_count < MAX_ASSETS_PER_USER,
        "Alcanzaste el límite de imágenes por cuenta."
    );
    let data = upload
        .asset_bytes(pool, *room, request_id, *size, max)
        .await?;
    let kind_owned = kind.clone();
    let (data, mime) = tokio::task::spawn_blocking(move || -> Result<(Vec<u8>, &'static str)> {
        let mime = validate_image(&data, &kind_owned)?;
        Ok((data, mime))
    })
    .await??;
    let insert =
        sqlx::query("INSERT INTO pc_chat_assets(kind,name,owner,mime,content) VALUES(?,?,?,?,?)")
            .bind(kind)
            .bind(name)
            .bind(owner)
            .bind(mime)
            .bind(data)
            .execute(pool)
            .await;
    match insert {
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {
            anyhow::bail!("Ese nombre ya existe.")
        }
        other => {
            other?;
            Ok(())
        }
    }
}
pub async fn delete(pool: &MySqlPool, user: u32, id: u32) -> Result<()> {
    let mut tx = pool.begin().await?;
    let owner: u32 = sqlx::query_scalar(
        "SELECT owner FROM pc_chat_assets WHERE id=? AND listed FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .context("No tenés permiso para eliminar esta imagen o ya se eliminó.")?;
    if owner != user {
        let allowed = crate::roles::can_moderate_target(
            pool,
            user,
            owner,
            crate::protocol::perms::MODERATE_MESSAGES,
        )
        .await?;
        ensure!(
            allowed,
            "No tenés permiso para eliminar esta imagen o ya se eliminó."
        );
    }
    let deleted = sqlx::query(
        "UPDATE pc_chat_assets SET listed=FALSE,name=CONCAT('~',id) WHERE id=? AND listed",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    ensure!(
        deleted.rows_affected() == 1,
        "No tenés permiso para eliminar esta imagen o ya se eliminó."
    );
    sqlx::query("DELETE FROM pc_chat_assets WHERE id=? AND NOT listed AND NOT EXISTS(SELECT 1 FROM pc_files WHERE asset_id=?)")
        .bind(id).bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}
