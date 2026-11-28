#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod capture;
mod displays;
mod ink_overlay;
mod loopback;
mod native_screen;
mod process_audio;
mod screen_encoder;
mod screen_pacer;
mod screen_preview;
mod shortcut;
mod updates;
use futures_util::{SinkExt, StreamExt};
use privatechat_protocol::Command;
use serde_json::Value;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{AppHandle, Manager, RunEvent, State, WindowEvent, ipc::Channel};
use tokio::sync::mpsc;
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

/// The live socket's command queue, plus a generation that `connect` and `disconnect` advance.
/// A handshake that finishes after a newer call belongs to an old generation and is dropped.
#[derive(Default)]
struct Connection(Arc<Mutex<(u64, Option<mpsc::Sender<Command>>)>>);

impl Connection {
    fn shutdown(&self) {
        let mut current = self.0.lock().unwrap_or_else(|e| e.into_inner());
        current.0 += 1;
        current.1.take();
    }
}

// The server pings every 25 seconds. Three missed pings mean the path is dead.
const SILENCE_LIMIT: Duration = Duration::from_secs(70);
const MAX_WS_FRAME_BYTES: usize = 4 * 1024 * 1024;
const WS_SEND_TIMEOUT: Duration = Duration::from_secs(10);

#[cfg(windows)]
fn harden_dll_search() {
    const LOAD_LIBRARY_SEARCH_APPLICATION_DIR: u32 = 0x0000_0200;
    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetDefaultDllDirectories(directory_flags: u32) -> i32;
    }
    unsafe {
        SetDefaultDllDirectories(
            LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
    }
}

fn shutdown_all_on_main_thread(app: &AppHandle) {
    app.state::<Connection>().shutdown();
    app.state::<shortcut::Shortcut>().shutdown();
    app.state::<ink_overlay::DesktopInk>().shutdown();
    app.state::<loopback::Loopback>().shutdown();
    app.state::<capture::Desktop>().shutdown();
    app.state::<native_screen::NativeScreen>()
        .shutdown_on_main_thread();
}

pub(crate) async fn shutdown_all_async(app: &AppHandle) {
    app.state::<Connection>().shutdown();
    app.state::<shortcut::Shortcut>().shutdown();
    app.state::<ink_overlay::DesktopInk>().shutdown();
    app.state::<loopback::Loopback>().shutdown();
    app.state::<capture::Desktop>().shutdown_async().await;
    app.state::<native_screen::NativeScreen>()
        .shutdown_async()
        .await;
}

fn endpoint(input: &str) -> Result<url::Url, String> {
    let url = url::Url::parse(input.trim()).map_err(|_| "Dirección de servidor inválida.")?;
    let local = match url.host() {
        Some(url::Host::Domain(name)) => name == "localhost",
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    if !(url.scheme() == "wss" || (local && url.scheme() == "ws")) {
        return Err("Usá wss:// para servidores remotos o ws:// para localhost.".into());
    }
    Ok(url)
}

#[tauri::command]
async fn connect(
    address: String,
    username: String,
    password: String,
    register: bool,
    token: Option<String>,
    events: Channel<Value>,
    connection: State<'_, Connection>,
) -> Result<(), String> {
    let url = endpoint(&address)?;
    let generation = {
        let mut current = connection.0.lock().unwrap_or_else(|e| e.into_inner());
        // Close any previous live socket cleanly before opening a new one.
        current.1.take();
        current.0 += 1;
        current.0
    };
    let superseded = || {
        connection
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .0
            != generation
    };
    let mut ws_config = WebSocketConfig::default();
    ws_config.max_message_size = Some(MAX_WS_FRAME_BYTES);
    ws_config.max_frame_size = Some(MAX_WS_FRAME_BYTES);
    let (mut socket, _) = tokio::time::timeout(
        Duration::from_secs(10),
        connect_async_with_config(url.as_str(), Some(ws_config), false),
    )
    .await
    .map_err(|_| "El servidor tardó demasiado en responder.")?
    .map_err(|_| "No se pudo conectar al servidor.")?;
    let auth = if let Some(token) = token {
        Command::ResumeSession { username, token }
    } else if register {
        Command::Register { username, password }
    } else {
        Command::Login { username, password }
    };
    let frame = rmp_serde::to_vec_named(&auth).map_err(|e| e.to_string())?;
    // Signing out or reconnecting while this handshake ran must not leave a hidden session.
    if superseded() {
        let _ = tokio::time::timeout(Duration::from_secs(1), socket.close(None)).await;
        return Err("Conexión cancelada.".into());
    }
    tokio::time::timeout(WS_SEND_TIMEOUT, socket.send(Message::Binary(frame.into())))
        .await
        .map_err(|_| "El servidor tardó demasiado en responder.")?
        .map_err(|e| e.to_string())?;
    let (send, mut outgoing) = mpsc::channel::<Command>(256);
    let installed = {
        let mut current = connection.0.lock().unwrap_or_else(|e| e.into_inner());
        if current.0 == generation {
            current.1 = Some(send);
            true
        } else {
            false
        }
    };
    if !installed {
        let _ = tokio::time::timeout(Duration::from_secs(1), socket.close(None)).await;
        return Err("Conexión cancelada.".into());
    }
    let conn_ref = connection.0.clone();
    tauri::async_runtime::spawn(async move {
        let mut heard = tokio::time::Instant::now();
        let mut watchdog = tokio::time::interval(Duration::from_secs(10));
        loop {
            tokio::select! {
                _ = watchdog.tick() => {
                    if heard.elapsed() > SILENCE_LIMIT { break }
                }
                next = socket.next() => match next {
                    Some(Ok(Message::Binary(frame))) => {
                        heard = tokio::time::Instant::now();
                        let Ok(event) = rmp_serde::from_slice::<Value>(&frame) else { break };
                        if events.send(event).is_err() { break }
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    _ => {
                        heard = tokio::time::Instant::now();
                        continue;
                    }
                },
                cmd = outgoing.recv() => {
                    let Some(cmd) = cmd else { break };
                    let Ok(data) = rmp_serde::to_vec_named(&cmd) else { break };
                    if !matches!(
                        tokio::time::timeout(
                            WS_SEND_TIMEOUT,
                            socket.send(Message::Binary(data.into())),
                        )
                        .await,
                        Ok(Ok(()))
                    ) {
                        break;
                    }
                }
            }
        }
        {
            let mut current = conn_ref.lock().unwrap_or_else(|e| e.into_inner());
            if current.0 == generation {
                current.1.take();
            }
        }
        let _ = events.send(serde_json::json!({"type":"disconnected"}));
    });
    Ok(())
}

#[tauri::command]
fn command(command: Command, connection: State<Connection>) -> Result<(), String> {
    let current = connection.0.lock().unwrap_or_else(|e| e.into_inner());
    current
        .1
        .as_ref()
        .ok_or("Sin conexión.")?
        .try_send(command)
        .map_err(|_| "No se pudo enviar. Volvé a intentar.".into())
}

#[tauri::command]
fn disconnect(connection: State<Connection>) {
    connection.shutdown();
}

fn main() {
    #[cfg(windows)]
    harden_dll_search();
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--capture-process-audio") {
        if let Some(pid) = args.next().and_then(|s| s.parse().ok())
            && process_audio::helper(pid).is_ok()
        {
            return;
        }
        std::process::exit(1);
    }
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(updates::PendingUpdate::default())
        .manage(Connection::default())
        .manage(ink_overlay::DesktopInk::default())
        .manage(shortcut::Shortcut::default())
        .manage(loopback::Loopback::default())
        .manage(capture::Desktop::default())
        .manage(native_screen::NativeScreen::default())
        .on_window_event(|window, event| {
            if matches!(
                event,
                WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed
            ) {
                shutdown_all_on_main_thread(window.app_handle());
            }
        })
        .invoke_handler(tauri::generate_handler![
            connect,
            command,
            disconnect,
            updates::check_desktop_update,
            updates::download_desktop_update,
            updates::install_desktop_update,
            ink_overlay::desktop_ink,
            shortcut::set_background_shortcut,
            capture::capture_windows,
            displays::capture_monitors,
            loopback::start_loopback,
            loopback::loopback_frame,
            loopback::stop_loopback,
            capture::start_capture,
            native_screen::prepare_native_screen,
            screen_preview::set_native_preview_visible,
            native_screen::connect_native_screen,
            native_screen::native_screen_stats,
            native_screen::stop_native_screen,
            capture::capture_frame,
            capture::stop_capture
        ])
        .build(tauri::generate_context!())
        .expect("could not start PrivateChat");
    app.run(|app_handle, event| {
        if matches!(event, RunEvent::ExitRequested { .. } | RunEvent::Exit) {
            shutdown_all_on_main_thread(app_handle);
        }
    });
}
