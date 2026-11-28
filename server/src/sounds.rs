use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sqlx::MySqlPool;

// Signed 16-bit mono PCM at 16 kHz. Six seconds fits one existing WebSocket frame.
const MAX_PCM: usize = 16000 * 2 * 6;
pub const ICONS: &[&str] = &[
    "🎵", "👏", "😂", "🎉", "🥁", "🔔", "❤️", "✨", "📣", "🐱", "🎸", "🚀",
];

pub async fn create(
    pool: &MySqlPool,
    account: u32,
    name: &str,
    icon: &str,
    audio: &str,
) -> Result<u32> {
    let ctx = crate::roles::account_context(pool, account).await?;
    ensure!(
        ctx.has(crate::protocol::perms::ADD_SOUNDS),
        "No tenés permiso para subir sonidos."
    );
    let name = name.trim();
    ensure!(
        !name.is_empty() && name.chars().count() <= 40 && !name.chars().any(char::is_control),
        "Nombre inválido."
    );
    if let Some(image) = icon.strip_prefix("data:image/png;base64,") {
        ensure!(image.len() <= 8192, "Ícono demasiado grande.");
        let image = image.to_owned();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let bytes = STANDARD.decode(&image).context("Ícono inválido.")?;
            let limits = png::Limits { bytes: 512 * 1024 };
            let mut reader = png::Decoder::new_with_limits(std::io::Cursor::new(bytes), limits)
                .read_info()
                .context("PNG inválido.")?;
            let info = reader.info();
            ensure!(
                info.width > 0
                    && info.height > 0
                    && info.width <= 48
                    && info.height <= 48
                    && info.animation_control.is_none(),
                "Ícono inválido."
            );
            let out_len = reader.output_buffer_size().context("PNG inválido.")?;
            ensure!(out_len <= 512 * 1024, "Ícono demasiado grande.");
            let mut pixels = vec![0; out_len];
            reader.next_frame(&mut pixels).context("PNG inválido.")?;
            Ok(())
        })
        .await??;
    } else {
        ensure!(ICONS.contains(&icon), "Elegí un ícono del panel.");
    }
    ensure!(
        audio.len() <= MAX_PCM.div_ceil(3) * 4,
        "El sonido supera los seis segundos."
    );
    let pcm = STANDARD.decode(audio).context("Audio inválido.")?;
    ensure!(
        !pcm.is_empty() && pcm.len() <= MAX_PCM && pcm.len() % 2 == 0,
        "Audio inválido."
    );
    let result = sqlx::query("INSERT INTO pc_sounds(name,icon,pcm) VALUES(?,?,?)")
        .bind(name)
        .bind(icon)
        .bind(pcm)
        .execute(pool)
        .await?;
    Ok(u32::try_from(result.last_insert_id())?)
}

pub async fn list(pool: &MySqlPool, before: Option<u32>) -> Result<Value> {
    let rows: Vec<(u32, String, String)> =
        sqlx::query_as("SELECT id,name,icon FROM pc_sounds WHERE id < ? ORDER BY id DESC LIMIT 24")
            .bind(before.map(u64::from).unwrap_or(u64::from(u32::MAX) + 1))
            .fetch_all(pool)
            .await?;
    Ok(json!(rows))
}

pub async fn data(pool: &MySqlPool, id: u32) -> Result<Value> {
    let pcm: Vec<u8> = sqlx::query_scalar("SELECT pcm FROM pc_sounds WHERE id=?")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .context("Sonido inexistente.")?;
    Ok(json!(STANDARD.encode(pcm)))
}

pub async fn mutes(pool: &MySqlPool, listener: u32) -> Result<Vec<u32>> {
    Ok(
        sqlx::query_scalar("SELECT sender FROM pc_sound_mutes WHERE listener=?")
            .bind(listener)
            .fetch_all(pool)
            .await?,
    )
}

pub async fn mute(pool: &MySqlPool, listener: u32, sender: u32, muted: bool) -> Result<()> {
    let query = if muted {
        "INSERT INTO pc_sound_mutes(listener,sender) VALUES(?,?) ON DUPLICATE KEY UPDATE sender=VALUES(sender)"
    } else {
        "DELETE FROM pc_sound_mutes WHERE listener=? AND sender=?"
    };
    sqlx::query(query)
        .bind(listener)
        .bind(sender)
        .execute(pool)
        .await?;
    Ok(())
}
