use crate::{hub::Peer, protocol::Command};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;
use sqlx::MySqlPool;

const CHUNK: usize = 192 * 1024;
const MIN_NON_FINAL_CHUNK: usize = 16 * 1024;
const MAX_CHUNKS: u32 = 512;
const MAX_FILE: usize = 50 * 1024 * 1024;

pub enum Attachment<'a> {
    Upload(Vec<(&'a str, &'a str, u32)>),
    Sticker(u32),
}

#[derive(Default)]
pub struct Upload {
    extras: Vec<Upload>,
    id: String,
    room: u32,
    size: usize,
    chunks: u32,
    finished_short: bool,
    has_parts: bool,
    storage_id: String,
    pool: Option<MySqlPool>,
}

impl Upload {
    pub fn clear_committed(&mut self) {
        self.has_parts = false;
        for extra in &mut self.extras {
            extra.has_parts = false;
        }
        *self = Self::default();
    }

    pub async fn append_part(
        &mut self,
        pool: &MySqlPool,
        peer: &Peer,
        room: u32,
        id: &str,
        position: u8,
        offset: u32,
        data: &str,
    ) -> Result<()> {
        if position == 0 {
            return self.append(pool, peer, room, id, offset, data).await;
        }
        let index = usize::from(position) - 1;
        ensure!(
            position < 10 && self.room == room && self.id == id && index <= self.extras.len(),
            "Secuencia de adjuntos inválida."
        );
        if index == self.extras.len() {
            ensure!(offset == 0, "Reiniciá la transferencia.");
            let mut extra = Upload::default();
            extra.append(pool, peer, room, id, offset, data).await?;
            self.extras.push(extra);
            return Ok(());
        }
        self.extras[index]
            .append(pool, peer, room, id, offset, data)
            .await
    }
    async fn append(
        &mut self,
        pool: &MySqlPool,
        peer: &Peer,
        room: u32,
        id: &str,
        offset: u32,
        data: &str,
    ) -> Result<()> {
        uuid::Uuid::parse_str(id).context("Transferencia inválida.")?;
        let chunk = STANDARD.decode(data).context("Bloque inválido.")?;
        ensure!(chunk.len() <= CHUNK, "Bloque demasiado grande.");
        if offset == 0 {
            *self = Self {
                extras: Vec::new(),
                id: id.to_owned(),
                room,
                storage_id: uuid::Uuid::new_v4().to_string(),
                size: 0,
                chunks: 0,
                finished_short: false,
                has_parts: false,
                pool: Some(pool.clone()),
            };
        }
        ensure!(
            self.id == id && self.room == room && self.size == offset as usize,
            "Reiniciá el envío del archivo."
        );
        ensure!(!self.finished_short, "Bloque demasiado pequeño.");
        ensure!(self.chunks < MAX_CHUNKS, "Demasiados bloques en el archivo.");
        ensure!(self.size + chunk.len() <= MAX_FILE, "El máximo es 50 MiB.");
        if !chunk.is_empty() {
            sqlx::query("INSERT INTO pc_file_parts (transfer,start_byte,bytes) VALUES(?,?,?)")
                .bind(&self.storage_id)
                .bind(offset)
                .bind(&chunk)
                .execute(pool)
                .await?;
            self.has_parts = true;
            self.chunks += 1;
        }
        if chunk.len() < MIN_NON_FINAL_CHUNK {
            self.finished_short = true;
        }
        self.size += chunk.len();
        peer.deliver(
            rmp_serde::to_vec_named(&json!({"type":"uploaded","transfer":id,"offset":self.size}))?
                .into(),
        );
        Ok(())
    }
    pub async fn asset_bytes(
        &self,
        pool: &MySqlPool,
        room: u32,
        id: &str,
        size: u32,
        max: usize,
    ) -> Result<Vec<u8>> {
        ensure!(
            self.id == id
                && self.room == room
                && self.size == size as usize
                && (1..=max).contains(&self.size),
            "Tamaño de imagen inválido."
        );
        let parts:Vec<Vec<u8>>=sqlx::query_scalar("SELECT bytes FROM pc_file_parts WHERE transfer=? AND message_id IS NULL ORDER BY start_byte")
            .bind(&self.storage_id).fetch_all(pool).await?;
        let bytes = parts.concat();
        ensure!(bytes.len() == self.size, "La imagen está incompleta.");
        Ok(bytes)
    }
    pub fn attachment<'a>(&'a self, cmd: &'a Command) -> Result<Option<Attachment<'a>>> {
        if let Command::Send {
            sticker: Some(id), ..
        } = cmd
        {
            return Ok(Some(Attachment::Sticker(*id)));
        }
        let Command::Attach {
            room,
            request_id,
            name,
            size,
            extra_files,
            ..
        } = cmd
        else {
            return Ok(None);
        };
        ensure!(
            extra_files.len() == self.extras.len(),
            "El grupo de adjuntos está incompleto."
        );
        let specs =
            std::iter::once((name, *size)).chain(extra_files.iter().map(|f| (&f.name, f.size)));
        let mut parts = Vec::new();
        for (upload, (name, size)) in std::iter::once(self).chain(&self.extras).zip(specs) {
            ensure!(
                upload.id == *request_id && upload.room == *room && upload.size == size as usize,
                "El archivo está incompleto."
            );
            let trimmed = name.trim();
            ensure!(
                !trimmed.is_empty()
                    && trimmed != "."
                    && trimmed != ".."
                    && trimmed.chars().count() <= 180
                    && !trimmed
                        .chars()
                        .any(|c| c.is_control() || matches!(c, '/' | '\\')),
                "Nombre de archivo inválido."
            );
            parts.push((trimmed, upload.storage_id.as_str(), size));
        }
        Ok(Some(Attachment::Upload(parts)))
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        if self.has_parts {
            if let Some(pool) = self.pool.take() {
                let transfer = std::mem::take(&mut self.storage_id);
                tokio::spawn(async move {
                    let _ = sqlx::query(
                        "DELETE FROM pc_file_parts WHERE transfer=? AND message_id IS NULL",
                    )
                    .bind(transfer)
                    .execute(&pool)
                    .await;
                });
            }
        }
    }
}

pub async fn download(
    pool: &MySqlPool,
    peer: &Peer,
    room: u32,
    id: u32,
    position: u8,
    offset: u32,
) -> Result<()> {
    let (bytes,size):(Vec<u8>,u32) = if position==0 { sqlx::query_as("SELECT CASE WHEN f.transfer IS NULL THEN SUBSTRING(COALESCE(a.content,f.content),?,?) ELSE COALESCE((SELECT SUBSTRING(p.bytes,?-p.start_byte+1) FROM pc_file_parts p WHERE p.transfer=f.transfer AND p.message_id=f.message_id AND p.start_byte<=? ORDER BY p.start_byte DESC LIMIT 1),_binary '') END, COALESCE(f.transfer_size,f.size) FROM pc_files f LEFT JOIN pc_chat_assets a ON a.id=f.asset_id JOIN pc_messages m ON f.message_id=m.id WHERE m.room_id=? AND m.id=? AND COALESCE(f.transfer_size,f.size)>=?")
        .bind(u64::from(offset)+1).bind(CHUNK as u32).bind(offset).bind(offset).bind(room).bind(id).bind(offset).fetch_optional(pool).await?
    } else {
        sqlx::query_as("SELECT COALESCE((SELECT SUBSTRING(p.bytes,?-p.start_byte+1) FROM pc_file_parts p WHERE p.transfer=x.transfer AND p.message_id=x.message_id AND p.start_byte<=? ORDER BY p.start_byte DESC LIMIT 1),_binary ''),x.size FROM pc_extra_files x JOIN pc_messages m ON m.id=x.message_id WHERE x.message_id=? AND m.room_id=? AND x.position=? AND x.size>=?")
            .bind(offset).bind(offset).bind(id).bind(room).bind(position).bind(offset).fetch_optional(pool).await?
    }.context("Archivo no disponible.")?;
    peer.deliver(rmp_serde::to_vec_named(&json!({"type":"downloaded","room":room,"message":id,"position":position,"offset":offset,"size":size,"chunk":STANDARD.encode(bytes)}))?.into());
    Ok(())
}
