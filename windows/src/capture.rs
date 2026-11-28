use std::{
    os::windows::io::OwnedHandle,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{State, ipc::Response};
use tokio::{
    io::AsyncReadExt,
    process::{Child, ChildStdout, Command},
    sync::watch,
    time::timeout,
};

struct FrameReader {
    frame_size: usize,
    output: ChildStdout,
    first: Option<Vec<u8>>,
}

struct Stream {
    id: String,
    child: Child,
    _job: OwnedHandle,
    reader: Arc<tokio::sync::Mutex<FrameReader>>,
}

#[derive(Default)]
enum CaptureState {
    #[default]
    Idle,
    Starting {
        id: String,
        cancel: watch::Sender<bool>,
    },
    Active(Box<Stream>),
}

#[derive(Default)]
pub struct Desktop(Arc<Mutex<CaptureState>>);

impl Desktop {
    pub fn shutdown(&self) {
        let taken = {
            let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
            match std::mem::take(&mut *slot) {
                CaptureState::Idle => None,
                CaptureState::Starting { cancel, .. } => {
                    let _ = cancel.send(true);
                    None
                }
                CaptureState::Active(stream) => Some(stream),
            }
        };
        if let Some(mut stream) = taken {
            let _ = stream.child.start_kill();
            // Dropping `stream._job` kills the process via JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE.
        }
    }

    pub async fn shutdown_async(&self) {
        let taken = {
            let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
            match std::mem::take(&mut *slot) {
                CaptureState::Idle => None,
                CaptureState::Starting { cancel, .. } => {
                    let _ = cancel.send(true);
                    None
                }
                CaptureState::Active(stream) => Some(stream),
            }
        };
        if let Some(mut stream) = taken {
            let _ = stream.child.kill().await;
        }
    }
}

struct StartGuard {
    state: Arc<Mutex<CaptureState>>,
    id: String,
    armed: bool,
}
impl Drop for StartGuard {
    fn drop(&mut self) {
        if self.armed {
            let mut slot = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(&*slot, CaptureState::Starting { id, .. } if id == &self.id) {
                *slot = CaptureState::Idle;
            }
        }
    }
}

pub(super) fn executable(env: &str, packaged: &str) -> Option<PathBuf> {
    let directory = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_owned));
    if let Some(path) = directory
        .map(|p| p.join("media").join(packaged))
        .filter(|p| p.is_file())
    {
        return Some(path);
    }
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os(env)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_file())
    {
        return Some(path);
    }
    #[cfg(not(debug_assertions))]
    let _ = env;
    None
}

async fn open(
    program: PathBuf,
    args: &[&str],
    id: &str,
    frame_size: usize,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Stream, String> {
    if *cancel.borrow() {
        return Err("Captura cancelada.".into());
    }
    let mut command = Command::new(program);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let mut child = command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| e.to_string())?;
    let process = child.raw_handle().ok_or("El proceso de captura terminó.")?;
    let job = match crate::screen_encoder::kill_on_close_job(process) {
        Ok(job) => job,
        Err(e) => {
            let _ = child.kill().await;
            return Err(e.to_string());
        }
    };
    let mut output = child
        .stdout
        .take()
        .ok_or("Salida de captura no disponible.")?;
    let mut first = vec![0; frame_size];
    let ready = tokio::select! {
        res = timeout(Duration::from_secs(12), output.read_exact(&mut first)) => {
            match res {
                Ok(Ok(_)) => Ok(()),
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => Err("La captura no produjo video.".into()),
            }
        }
        _ = cancel.wait_for(|&c| c) => Err("Captura cancelada.".into()),
    };
    if let Err(e) = ready {
        let _ = child.kill().await;
        return Err(e);
    }
    Ok(Stream {
        id: id.into(),
        child,
        _job: job,
        reader: Arc::new(tokio::sync::Mutex::new(FrameReader {
            frame_size,
            output,
            first: Some(first),
        })),
    })
}

#[cfg(windows)]
#[tauri::command]
pub fn capture_windows() -> Vec<(String, String)> {
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM},
        UI::WindowsAndMessaging::{
            EnumWindows, GA_ROOT, GetAncestor, GetWindowTextLengthW, GetWindowTextW,
            IsWindowVisible,
        },
    };
    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> i32 {
        unsafe {
            if IsWindowVisible(hwnd) == 0 || GetAncestor(hwnd, GA_ROOT) != hwnd {
                return 1;
            }
            let len = GetWindowTextLengthW(hwnd);
            if len > 0 {
                let mut buf = vec![0u16; (len + 1) as usize];
                let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), len + 1);
                if n > 0 {
                    let title = String::from_utf16_lossy(&buf[..n as usize]);
                    if title != "Program Manager" {
                        (&mut *(data as *mut Vec<(String, String)>))
                            .push(((hwnd as usize).to_string(), title));
                    }
                }
            }
            1
        }
    }
    let mut list = Vec::new();
    unsafe {
        EnumWindows(Some(visit), &mut list as *mut _ as LPARAM);
    }
    list
}

#[tauri::command]
pub async fn start_capture(
    id: String,
    width: usize,
    fps: u32,
    window_id: Option<String>,
    monitor_id: Option<String>,
    state: State<'_, Desktop>,
) -> Result<String, String> {
    let height = u32::try_from(width)
        .ok()
        .and_then(crate::screen_encoder::frame_height)
        .ok_or("Resolución inválida.")? as usize;
    if ![15, 24, 30, 60].contains(&fps) {
        return Err("Frecuencia inválida.".into());
    }
    let frame_size = width * height * 3 / 2;
    let monitor = crate::displays::resolve(monitor_id.as_deref())?;
    let window_hwnd = window_id
        .as_deref()
        .map(|handle| {
            let parsed = handle.parse::<usize>().map_err(|_| "Ventana inválida.")?;
            if !capture_windows().iter().any(|(id, _)| id == handle) {
                return Err("La ventana se cerró.".into());
            }
            Ok::<_, String>(parsed)
        })
        .transpose()?;

    let (cancel_tx, mut cancel_rx) = watch::channel(false);
    {
        let mut slot = state.0.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(&*slot, CaptureState::Idle) {
            return Err("Ya hay una captura en curso.".into());
        }
        *slot = CaptureState::Starting {
            id: id.clone(),
            cancel: cancel_tx,
        };
    }
    let mut start_guard = StartGuard {
        state: state.0.clone(),
        id: id.clone(),
        armed: true,
    };

    let target = if let Some(hwnd) = window_hwnd {
        format!("window-handle={hwnd}")
    } else {
        monitor.map_or_else(
            || "monitor-index=0".into(),
            |id| format!("monitor-handle={id}"),
        )
    };
    let speed = format!("video/x-raw(memory:D3D11Memory),framerate={fps}/1");
    let size = format!("video/x-raw(memory:D3D11Memory),format=NV12,width={width},height={height}");
    let mut args = vec![
        "-q",
        "d3d11screencapturesrc",
        &target,
        "show-cursor=true",
        "!",
        &speed,
        "!",
        "d3d11convert",
        "!",
        &size,
        "!",
        "d3d11download",
        "!",
        "videoconvert",
        "!",
        "video/x-raw,format=I420",
        "!",
        "fdsink",
        "fd=1",
    ];
    if window_hwnd.is_some() {
        args.insert(2, "capture-api=wgc");
    }
    if let Some(gst) = executable(
        "PRIVATECHAT_GSTREAMER_LAUNCH",
        "gst-capture/bin/gst-launch-1.0.exe",
    ) {
        if let Ok(mut stream) = open(gst, &args, &id, frame_size, &mut cancel_rx).await {
            let committed = {
                let mut slot = state.0.lock().unwrap_or_else(|e| e.into_inner());
                if matches!(&*slot, CaptureState::Starting { id: cur, .. } if cur == &id)
                    && !*cancel_rx.borrow()
                {
                    *slot = CaptureState::Active(Box::new(stream));
                    start_guard.armed = false;
                    return Ok("GStreamer".into());
                } else {
                    false
                }
            };
            if !committed {
                let _ = stream.child.kill().await;
                return Err("Captura cancelada.".into());
            }
        } else if *cancel_rx.borrow() {
            return Err("Captura cancelada.".into());
        }
    }

    let ffmpeg = executable("PRIVATECHAT_FFMPEG", "ffmpeg.exe")
        .ok_or("Ni GStreamer ni FFmpeg pudieron capturar esta fuente.")?;
    let fps_text = fps.to_string();
    let input = window_hwnd.map(|h| format!("hwnd={h}")).unwrap_or_else(|| {
        monitor.map_or_else(
            || format!("ddagrab=output_idx=0:framerate={fps}:draw_mouse=1"),
            |id| format!("gfxcapture=hmonitor={id}:max_framerate={fps}:dup_frames=1"),
        )
    });
    let prefix = if window_hwnd.is_some() {
        ""
    } else {
        "hwdownload,format=bgra,"
    };
    let filter = format!(
        "{prefix}scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,format=yuv420p"
    );
    let mut args = vec!["-nostdin", "-hide_banner", "-loglevel", "error", "-f"];
    if window_hwnd.is_some() {
        args.extend(["gdigrab", "-framerate", &fps_text]);
    } else {
        args.push("lavfi");
    }
    args.extend([
        "-i", &input, "-vf", &filter, "-an", "-threads", "1", "-f", "rawvideo", "pipe:1",
    ]);
    let mut stream = open(ffmpeg, &args, &id, frame_size, &mut cancel_rx)
        .await
        .map_err(|_| {
            if *cancel_rx.borrow() {
                "Captura cancelada.".to_string()
            } else {
                "Ni GStreamer ni FFmpeg pudieron capturar esta fuente.".to_string()
            }
        })?;
    let committed = {
        let mut slot = state.0.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(&*slot, CaptureState::Starting { id: cur, .. } if cur == &id)
            && !*cancel_rx.borrow()
        {
            *slot = CaptureState::Active(Box::new(stream));
            start_guard.armed = false;
            return Ok("FFmpeg".into());
        } else {
            false
        }
    };
    if !committed {
        let _ = stream.child.kill().await;
        return Err("Captura cancelada.".into());
    }
    Ok("FFmpeg".into())
}

#[tauri::command]
pub async fn capture_frame(id: String, state: State<'_, Desktop>) -> Result<Response, String> {
    let reader = {
        let slot = state.0.lock().unwrap_or_else(|e| e.into_inner());
        let CaptureState::Active(stream) = &*slot else {
            return Err("La captura terminó.".into());
        };
        if stream.id != id {
            return Err("La captura terminó.".into());
        }
        stream.reader.clone()
    };
    let mut reader = reader.lock().await;
    if let Some(frame) = reader.first.take() {
        return Ok(Response::new(frame));
    }
    let mut frame = vec![0; reader.frame_size];
    if !matches!(
        timeout(Duration::from_secs(3), reader.output.read_exact(&mut frame)).await,
        Ok(Ok(_))
    ) {
        drop(reader);
        let taken = {
            let mut slot = state.0.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(&*slot, CaptureState::Active(s) if s.id == id) {
                match std::mem::take(&mut *slot) {
                    CaptureState::Active(s) => Some(s),
                    _ => None,
                }
            } else {
                None
            }
        };
        if let Some(mut stream) = taken {
            let _ = stream.child.kill().await;
        }
        return Err("Se interrumpió la captura del monitor.".into());
    }
    Ok(Response::new(frame))
}

#[tauri::command]
pub async fn stop_capture(id: String, state: State<'_, Desktop>) -> Result<(), String> {
    let taken = {
        let mut slot = state.0.lock().unwrap_or_else(|e| e.into_inner());
        match &*slot {
            CaptureState::Starting { id: cur, cancel } if cur == &id => {
                let _ = cancel.send(true);
                *slot = CaptureState::Idle;
                None
            }
            CaptureState::Active(s) if s.id == id => match std::mem::take(&mut *slot) {
                CaptureState::Active(s) => Some(s),
                _ => None,
            },
            _ => None,
        }
    };
    if let Some(mut stream) = taken {
        let _ = stream.child.kill().await;
    }
    Ok(())
}
