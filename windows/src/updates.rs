use serde_json::{Value, json};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, State, ipc::Channel};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufWriter};
use tokio::sync::Mutex;

const MAX_UPDATE_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Default)]
pub struct PendingUpdate(Mutex<Option<Update>>);

async fn read_cached_update(path: &std::path::Path) -> Result<Vec<u8>, String> {
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|e| e.to_string())?;
    let meta = file.metadata().await.map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_UPDATE_BYTES {
        return Err("Archivo de actualización inválido.".into());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_UPDATE_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|e| e.to_string())?;
    check_download_size(bytes.len() as u64)?;
    Ok(bytes)
}

fn check_download_size(size: u64) -> Result<(), String> {
    if size > MAX_UPDATE_BYTES {
        return Err("El instalador supera el tamaño máximo permitido.".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn check_desktop_update(
    app: AppHandle,
    pending: State<'_, PendingUpdate>,
) -> Result<Value, String> {
    let mut pending = pending
        .0
        .try_lock()
        .map_err(|_| "Hay una actualización en curso.")?;
    *pending = None;
    let config = app.config().plugins.0.get("updater");
    if config
        .and_then(|v| v["endpoints"].as_array())
        .is_none_or(|urls| urls.is_empty())
    {
        return Ok(json!({"configured":false, "current":app.package_info().version.to_string()}));
    }
    let updater = app
        .updater_builder()
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|e| e.to_string())?;
    let update = updater.check().await.map_err(|e| e.to_string())?;
    if let Some(update) = update {
        if update.download_url.scheme() != "https" {
            return Err("El instalador requiere HTTPS.".into());
        }
        let result = json!({"configured":true,"version":update.version,"notes":update.body});
        *pending = Some(update);
        Ok(result)
    } else {
        Ok(json!({"configured":true}))
    }
}

#[tauri::command]
pub async fn download_desktop_update(
    app: AppHandle,
    version: String,
    progress: Channel<Value>,
    pending: State<'_, PendingUpdate>,
) -> Result<(), String> {
    let pending = pending
        .0
        .try_lock()
        .map_err(|_| "Hay una actualización en curso.")?;
    let update = pending
        .as_ref()
        .filter(|candidate| candidate.version == version)
        .ok_or("Volvé a buscar la actualización.")?;
    let cache = cache_file(&app)?;
    if let Ok(bytes) = read_cached_update(&cache).await
        && update.verify(&bytes).is_ok()
    {
        return Ok(());
    }
    let mut client = reqwest::Client::builder().https_only(true);
    if let Some(duration) = update.timeout {
        client = client.timeout(duration);
    }
    if update.no_proxy {
        client = client.no_proxy();
    } else if let Some(proxy) = &update.proxy {
        client = client.proxy(reqwest::Proxy::all(proxy.clone()).map_err(|e| e.to_string())?);
    }
    let mut headers = update.headers.clone();
    headers
        .entry(reqwest::header::ACCEPT)
        .or_insert(reqwest::header::HeaderValue::from_static(
            "application/octet-stream",
        ));
    let mut response = client
        .build()
        .map_err(|e| e.to_string())?
        .get(update.download_url.clone())
        .headers(headers)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.to_string())?;
    let total = response.content_length();
    if let Some(total) = total {
        check_download_size(total)?;
    }
    let dir = cache.parent().expect("cache file has a parent");
    tokio::fs::create_dir_all(dir)
        .await
        .map_err(|e| e.to_string())?;
    let (file, temp_path) = tempfile::NamedTempFile::new_in(dir)
        .map_err(|e| e.to_string())?
        .into_parts();
    let mut output = BufWriter::new(tokio::fs::File::from_std(file));
    let mut received = 0u64;
    let mut last = None;
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        received += chunk.len() as u64;
        check_download_size(received)?;
        output.write_all(&chunk).await.map_err(|e| e.to_string())?;
        if last.is_none_or(|t: Instant| t.elapsed() >= Duration::from_millis(120))
            || total == Some(received)
        {
            let _ = progress.send(json!({"received":received,"total":total}));
            last = Some(Instant::now());
        }
    }
    output.flush().await.map_err(|e| e.to_string())?;
    drop(output);
    let _ = progress.send(json!({"verifying":true}));
    let bytes = read_cached_update(&temp_path).await?;
    update.verify(&bytes).map_err(|e| e.to_string())?;
    temp_path.persist(cache).map_err(|e| e.to_string())
}

fn cache_file(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_cache_dir()
        .map(|dir| dir.join("windows-update.bin"))
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn verifies_download_and_cached_file_size_limits() {
        assert!(check_download_size(MAX_UPDATE_BYTES).is_ok());
        assert!(check_download_size(MAX_UPDATE_BYTES + 1).is_err());
        let file = tempfile::NamedTempFile::new().unwrap();
        assert!(read_cached_update(file.path()).await.is_err());
        file.as_file().set_len(MAX_UPDATE_BYTES + 1).unwrap();
        assert!(read_cached_update(file.path()).await.is_err());
    }
}

#[tauri::command]
pub async fn install_desktop_update(
    app: AppHandle,
    version: String,
    pending: State<'_, PendingUpdate>,
) -> Result<(), String> {
    let mut pending = pending
        .0
        .try_lock()
        .map_err(|_| "Hay una actualización en curso.")?;
    if pending.as_ref().is_none_or(|u| u.version != version) {
        return Err("Volvé a buscar la actualización.".into());
    }
    let update = pending.take().unwrap();
    let bytes = match read_cached_update(&cache_file(&app)?).await {
        Ok(bytes) => bytes,
        Err(err) => {
            *pending = Some(update);
            return Err(err);
        }
    };
    crate::shutdown_all_async(&app).await;
    let (update, result) = tokio::task::spawn_blocking(move || {
        let res = update.install(bytes).map_err(|e| e.to_string());
        (update, res)
    })
    .await
    .map_err(|e| e.to_string())?;
    if result.is_err() {
        *pending = Some(update);
    }
    result
}
