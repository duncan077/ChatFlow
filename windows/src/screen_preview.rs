use libloading::Library;
use std::{
    ffi::c_void,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tauri::WebviewWindow;
use windows_core::Interface;

const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x0000_0100;
const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;

#[repr(C)]
#[derive(Copy, Clone)]
pub struct Luid {
    pub low_part: u32,
    pub high_part: i32,
}

type Start =
    unsafe extern "C" fn(*mut c_void, *const u16, *const u16, u32, u64, Luid, u32, *mut i32) -> i32;
type Visibility = unsafe extern "C" fn(*const u16, i32);
type Close = unsafe extern "C" fn(*const u16);

fn library() -> Result<&'static Library, String> {
    static LIBRARY: OnceLock<Result<Library, String>> = OnceLock::new();
    LIBRARY
        .get_or_init(|| {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let dll = exe
                .parent()
                .ok_or("Carpeta de la app no disponible.")?
                .join("media/privatechat-preview.dll");
            let loaded = unsafe {
                libloading::os::windows::Library::load_with_flags(
                    dll,
                    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
            }
            .map_err(|e| e.to_string())?;
            Ok(Library::from(loaded))
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn wide(s: &str) -> Result<Vec<u16>, String> {
    if s.is_empty() || s.contains('\0') {
        return Err("Identificador de vista previa inválido.".into());
    }
    Ok(s.encode_utf16().chain(Some(0)).collect())
}

fn close_on_sta(id: &[u16]) {
    if let Ok(dll) = library()
        && let Ok(close) = unsafe { dll.get::<Close>(b"close_preview") }
    {
        unsafe { close(id.as_ptr()) };
    }
}

pub struct Preview {
    window: WebviewWindow,
    id: Vec<u16>,
    closed: Arc<AtomicBool>,
}
impl Preview {
    pub async fn open(
        window: WebviewWindow,
        id: String,
        pid: u32,
        handle: u64,
        adapter: Luid,
        fps: u32,
    ) -> Result<Self, String> {
        let dll = library()?;
        let start = unsafe {
            *dll.get::<Start>(b"start_preview_at_fps")
                .map_err(|e| e.to_string())?
        };
        let url = window.url().map_err(|e| e.to_string())?;
        if url.host_str() != Some("tauri.localhost") || !matches!(url.scheme(), "http" | "https") {
            return Err("La vista previa sólo está disponible dentro de la app.".into());
        }
        let origin = wide(&url.origin().ascii_serialization())?;
        let stream = wide(&id)?;
        let stream_for_call = stream.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        window
            .with_webview(move |webview| {
                let mut step = 0;
                let result = unsafe {
                    start(
                        webview.environment().as_raw(),
                        stream_for_call.as_ptr(),
                        origin.as_ptr(),
                        pid,
                        handle,
                        adapter,
                        fps,
                        &mut step,
                    )
                };
                let _ = tx.send((result, step));
            })
            .map_err(|e| e.to_string())?;
        let (status, step) = rx.await.map_err(|e| e.to_string())?;
        if status < 0 {
            return Err(format!(
                "WebView2 no pudo abrir la textura (etapa {step}, {:08X}).",
                status
            ));
        }
        Ok(Self {
            window,
            id: stream,
            closed: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Synchronously close preview when already executing on the WebView STA thread
    /// (e.g., WindowEvent::CloseRequested / RunEvent::Exit).
    pub fn close_now(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            close_on_sta(&self.id);
        }
    }

    /// Close preview on the WebView STA thread and wait briefly for completion
    /// (e.g., before installing an update from a background async command).
    pub async fn close_async(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let id = self.id.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        if self
            .window
            .with_webview(move |_| {
                close_on_sta(&id);
                let _ = tx.send(());
            })
            .is_ok()
        {
            let _ = tokio::time::timeout(Duration::from_millis(500), rx).await;
        }
    }
}
impl Drop for Preview {
    fn drop(&mut self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let id = self.id.clone();
        let _ = self.window.with_webview(move |_| close_on_sta(&id));
    }
}

#[tauri::command]
pub async fn set_native_preview_visible(
    window: WebviewWindow,
    id: String,
    visible: bool,
) -> Result<(), String> {
    let id = wide(&id)?;
    let set = unsafe {
        *library()?
            .get::<Visibility>(b"set_preview_visible")
            .map_err(|e| e.to_string())?
    };
    window
        .with_webview(move |_| unsafe { set(id.as_ptr(), i32::from(visible)) })
        .map_err(|e| e.to_string())
}
