use crate::{capture::capture_windows, screen_preview::Luid};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::{ffi::c_void, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, BufReader},
    process::{Child, ChildStdout, Command},
    sync::watch,
    time::timeout,
};

pub struct Settings {
    pub width: u32,
    pub fps: u32,
    pub kbps: u32,
    pub texture_only: bool,
    pub window: Option<usize>,
    pub monitor: Option<usize>,
}

pub fn frame_height(width: u32) -> Option<u32> {
    match width {
        480 => Some(360),
        640 => Some(480),
        960 | 1280 | 1920 | 2560 | 3840 => Some(width * 9 / 16),
        _ => None,
    }
}

impl Settings {
    pub fn validate(&self) -> Result<(), String> {
        if frame_height(self.width).is_none()
            || ![15, 24, 30, 60].contains(&self.fps)
            || !(128..=20000).contains(&self.kbps)
        {
            return Err("Calidad de pantalla inválida.".into());
        }
        if let Some(hwnd) = self.window {
            let handle = hwnd.to_string();
            if !capture_windows().iter().any(|(id, _)| id == &handle) {
                return Err("La ventana se cerró.".into());
            }
        }
        Ok(())
    }

    fn gst(&self, encoder: &str) -> String {
        let source = self
            .window
            .map(|id| format!("capture-api=wgc window-handle={id}"))
            .unwrap_or_else(|| {
                self.monitor.map_or_else(
                    || "monitor-index=0".into(),
                    |id| format!("monitor-handle={id}"),
                )
            });
        let width = self.width;
        let height = frame_height(width).expect("validated screen size");
        let fps = self.fps;
        let kbps = self.kbps;
        let capture = format!(
            "d3d11screencapturesrc {source} ! video/x-raw(memory:D3D11Memory),framerate={fps}/1 ! \
            d3d11compositor background=black sink_0::width={width} sink_0::height={height} sink_0::sizing-policy=keep-aspect-ratio ! \
            video/x-raw(memory:D3D11Memory),format=NV12,width={width},height={height},framerate={fps}/1"
        );
        if encoder == "texture" {
            return format!("{capture} ! appsink name=preview sync=false max-buffers=1 drop=true");
        }
        // An IDR every two seconds bounds how long a viewer can stay broken if a
        // refresh request is lost. Joins and decoder loss still force one over RTCP.
        let gop = fps * 2;
        let rate_control = if encoder.starts_with("nvd3d11") {
            // Leave room for a detailed IDR within the relay's twelve-frame queue.
            let vbv = (kbps * 8).div_ceil(fps).min(kbps.div_ceil(4));
            format!(
                "rc-mode=cbr tune=ultra-low-latency zerolatency=true strict-gop=true multi-pass=two-pass-quarter vbv-buffer-size={vbv}"
            )
        } else if encoder == "mfh264enc" {
            "rc-mode=cbr low-latency=true".into()
        } else {
            "rate-control=cbr".into()
        };
        let parser = "video/x-h264,profile=constrained-baseline ! h264parse config-interval=-1 ! video/x-h264,alignment=au,stream-format=byte-stream";
        // Both sinks see the same captured composition. Each preview pull is
        // nonblocking and retains at most one GPU texture.
        format!(
            "{capture} ! tee name=t \
            t. ! queue max-size-buffers=1 leaky=downstream ! appsink name=preview sync=false async=false max-buffers=1 drop=true \
            t. ! queue max-size-buffers=2 leaky=downstream ! d3d11convert ! capsfilter name=encode_size caps=video/x-raw(memory:D3D11Memory),format=NV12,width={width},height={height} ! \
            {encoder} name=encoder {rate_control} bitrate={kbps} gop-size={gop} ! {parser} ! appsink name=encoded sync=false async=false max-buffers=2"
        )
    }

    fn ffmpeg(&self, encoder: &str) -> Vec<String> {
        let source = self
            .window
            .map(|id| format!("hwnd={id}"))
            .unwrap_or_else(|| {
                self.monitor
                    .map_or_else(|| "monitor_idx=0".into(), |id| format!("hmonitor={id}"))
            });
        vec![
            source,
            self.width.to_string(),
            self.fps.to_string(),
            self.kbps.to_string(),
            encoder.into(),
            frame_height(self.width)
                .expect("validated screen size")
                .to_string(),
        ]
    }
}

pub struct Encoder {
    pub output: BufReader<ChildStdout>,
    pub child: Child,
    pub backend: String,
    pub _job: OwnedHandle,
    pub adapter: Luid,
    pub texture: u64,
}

pub async fn read_sample(
    output: &mut BufReader<ChildStdout>,
) -> std::io::Result<(u64, u32, Vec<u8>)> {
    let timestamp = output.read_u64_le().await?;
    let size = output.read_u32_le().await? as usize;
    let dimensions = output.read_u32_le().await?;
    if !(1..=16 * 1024 * 1024).contains(&size) {
        return Err(std::io::Error::other("Longitud de cuadro inválida."));
    }
    let mut data = vec![0; size];
    output.read_exact(&mut data).await?;
    Ok((timestamp, dimensions, data))
}

pub(crate) fn kill_on_close_job(process: *mut c_void) -> std::io::Result<OwnedHandle> {
    use windows_sys::Win32::System::JobObjects::*;
    if process.is_null() {
        return Err(std::io::Error::other("El proceso se cerró."));
    }
    unsafe {
        let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(handle);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of_val(&limits) as u32,
        ) == 0
            || AssignProcessToJobObject(job.as_raw_handle(), process) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }
}

async fn try_encoder(
    program: &Path,
    args: &[String],
    backend: String,
    texture_only: bool,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Encoder, String> {
    if *cancel.borrow() {
        return Err("Captura cancelada.".into());
    }
    let mut command = Command::new(program);
    command.creation_flags(0x08000000);
    let mut child = command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| e.to_string())?;
    let process = child.raw_handle().ok_or("El encoder se cerró.")?;
    let job = match kill_on_close_job(process) {
        Ok(job) => job,
        Err(e) => {
            let _ = child.kill().await;
            return Err(e.to_string());
        }
    };
    let mut output = BufReader::new(
        child
            .stdout
            .take()
            .ok_or("Salida de captura no disponible.")?,
    );
    let handshake = async {
        let mut header = [0; 4];
        output.read_exact(&mut header).await?;
        if &header != b"D3P3" {
            return Err(std::io::Error::other("Cabecera de captura inválida."));
        }
        let low_part = output.read_u32_le().await?;
        let high_part = output.read_i32_le().await?;
        let texture = output.read_u64_le().await?;
        // An encoder that exports a texture but never produces a frame is unusable.
        if !texture_only {
            read_sample(&mut output).await?;
        }
        Ok((Luid { low_part, high_part }, texture))
    };
    let result = tokio::select! {
        res = timeout(Duration::from_secs(6), handshake) => {
            match res {
                Ok(Ok(pair)) => Ok(pair),
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => Err("Tiempo de captura agotado.".into()),
            }
        }
        _ = cancel.wait_for(|&c| c) => Err("Captura cancelada.".into()),
    };
    let (adapter, texture) = match result {
        Ok(pair) => pair,
        Err(e) => {
            let _ = child.kill().await;
            return Err(e);
        }
    };
    Ok(Encoder {
        output,
        child,
        backend,
        _job: job,
        adapter,
        texture,
    })
}

pub async fn start(s: &Settings, cancel: &mut watch::Receiver<bool>) -> Result<Encoder, String> {
    s.validate()?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let media = exe
        .parent()
        .ok_or("Carpeta de la app no disponible.")?
        .join("media");
    let gst_names: &[&str] = if s.texture_only {
        &["texture"]
    } else {
        &["nvd3d11h264enc", "qsvh264enc", "amfh264enc", "mfh264enc"]
    };
    let ff_names: &[&str] = if s.texture_only {
        &["texture"]
    } else {
        &["h264_nvenc", "h264_amf", "h264_mf"]
    };
    for (engine, path, names) in [
        (
            "GStreamer",
            media.join("gst-capture/bin/privatechat-gst-screen.exe"),
            gst_names,
        ),
        (
            "FFmpeg",
            media.join("privatechat-ffmpeg-screen.exe"),
            ff_names,
        ),
    ] {
        if !path.is_file() {
            continue;
        }
        for &name in names {
            if *cancel.borrow() {
                return Err("Captura cancelada.".into());
            }
            let args = if engine == "GStreamer" {
                vec![
                    s.gst(name),
                    s.width.to_string(),
                    frame_height(s.width).unwrap().to_string(),
                    s.kbps.to_string(),
                    s.fps.to_string(),
                ]
            } else {
                s.ffmpeg(name)
            };
            match try_encoder(
                &path,
                &args,
                format!(
                    "{engine} · GPU D3D11 · {}",
                    if s.texture_only {
                        "WebRTC adaptable"
                    } else {
                        name
                    }
                ),
                s.texture_only,
                cancel,
            )
            .await
            {
                Ok(encoder) => return Ok(encoder),
                Err(_) if *cancel.borrow() => return Err("Captura cancelada.".into()),
                Err(_) => continue,
            }
        }
    }
    Err("No se encontró un codificador D3D11 compatible.".into())
}
