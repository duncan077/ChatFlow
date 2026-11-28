use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::io::{AsHandle, AsRawHandle};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc as queue, oneshot};
use windows_sys::Win32::System::Console::{STD_OUTPUT_HANDLE, SetStdHandle};

const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x0000_0100;
const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;

static PCM: OnceLock<Mutex<File>> = OnceLock::new();

unsafe extern "C" {
    fn _open(path: *const std::ffi::c_char, oflag: i32, ...) -> i32;
    fn _dup2(fd: i32, target: i32) -> i32;
    fn _close(fd: i32) -> i32;
}

/// Immediately terminate the helper process without running CRT `exit()` /
/// `DllMain(DLL_PROCESS_DETACH)`, which can deadlock against active WASAPI threads.
fn terminate_helper() -> ! {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    unsafe {
        TerminateProcess(GetCurrentProcess(), 0);
    }
    std::process::abort()
}

// The native library owns a process-global callback. A helper gives each share
// a separate lifetime, including when a device closes during a callback.
unsafe extern "system" fn samples(data: *const u8, len: u32) {
    if data.is_null() || len == 0 || !len.is_multiple_of(4) {
        return;
    }
    let data = unsafe { std::slice::from_raw_parts(data, len as usize) };
    let Some(out) = PCM.get() else {
        return;
    };
    let failed = {
        let mut guard = out.lock().unwrap_or_else(|e| e.into_inner());
        guard.write_all(data).is_err()
    };
    if failed {
        terminate_helper();
    }
}

pub fn helper(pid: u32) -> Result<(), Box<dyn std::error::Error>> {
    let dll = std::env::current_exe()?
        .with_file_name("media")
        .join("ApplicationLoopback.dll");
    // The legacy DLL prints diagnostics to stdout, even from DllMain.
    // Reserve the inherited binary pipe for the callback before loading it.
    let pipe = File::from(std::io::stdout().as_handle().try_clone_to_owned()?);
    PCM.set(Mutex::new(pipe))
        .map_err(|_| "Captura ya iniciada.")?;
    let sink = File::options().write(true).open(r"\\.\NUL")?;
    unsafe {
        let fd = _open(c"NUL".as_ptr(), 1);
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let duplicated = _dup2(fd, 1);
        _close(fd);
        if duplicated != 0 || SetStdHandle(STD_OUTPUT_HANDLE, sink.as_raw_handle()) == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    let lib = unsafe {
        libloading::os::windows::Library::load_with_flags(
            dll,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )?
    };
    unsafe {
        let set = lib.get::<unsafe extern "system" fn(unsafe extern "system" fn(*const u8, u32))>(
            b"SetAudioCallback",
        )?;
        let start = lib.get::<unsafe extern "system" fn(u32, u8, u16, u32, u16) -> i32>(
            b"StartCaptureAsync",
        )?;
        set(samples);
        // Closing the parent pipe releases the helper even if startup blocks.
        std::thread::spawn(|| {
            let _ = std::io::stdin().read(&mut [0u8]);
            terminate_helper();
        });
        let result = start(pid, 1, 2, 48000, 16);
        if result < 0 {
            return Err(format!("WASAPI HRESULT {result:#x}").into());
        }
        loop {
            std::thread::park();
        }
    }
}

pub fn capture(
    window: String,
    tx: queue::Sender<Vec<u8>>,
    until: mpsc::Receiver<()>,
    announce: oneshot::Sender<Result<u32, String>>,
    on_exit: impl FnOnce(),
) {
    let reader_eof = Arc::new(AtomicBool::new(false));
    let open = || -> Result<_, String> {
        let hwnd = window.parse::<usize>().map_err(|_| "Ventana inválida.")?;
        if !crate::capture::capture_windows()
            .iter()
            .any(|(id, _)| id == &window)
        {
            return Err("La ventana seleccionada se cerró.".into());
        }
        let mut pid = 0;
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                hwnd as _, &mut pid,
            );
        }
        if pid == 0 {
            return Err("La aplicación ya no está disponible.".into());
        }
        let mut child = Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
            .arg("--capture-process-audio")
            .arg(pid.to_string())
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let job = match crate::screen_encoder::kill_on_close_job(child.as_raw_handle()) {
            Ok(job) => job,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.to_string());
            }
        };
        let mut source = child.stdout.take().expect("piped stdout");
        let eof_flag = reader_eof.clone();
        std::thread::spawn(move || {
            let mut frame = [0u8; 3840]; // 20 ms of stereo PCM16.
            while source.read_exact(&mut frame).is_ok() {
                let bytes = frame
                    .chunks_exact(2)
                    .flat_map(|pair| {
                        (i16::from_le_bytes([pair[0], pair[1]]) as f32 / 32768.0).to_le_bytes()
                    })
                    .collect();
                if let Err(queue::error::TrySendError::Closed(_)) = tx.try_send(bytes) {
                    break;
                }
            }
            eof_flag.store(true, Ordering::Release);
        });
        Ok((child, job))
    };
    match open() {
        Ok((mut child, _job)) => {
            // Silent applications do not necessarily produce a first packet.
            let deadline = Instant::now() + Duration::from_millis(800);
            let mut ok = true;
            loop {
                if reader_eof.load(Ordering::Acquire) || !matches!(child.try_wait(), Ok(None)) {
                    ok = false;
                    break;
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match until.recv_timeout(remaining.min(Duration::from_millis(50))) {
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok && matches!(child.try_wait(), Ok(None)) {
                if announce.send(Ok(48000)).is_ok() {
                    while let Err(mpsc::RecvTimeoutError::Timeout) =
                        until.recv_timeout(Duration::from_millis(200))
                    {
                        if reader_eof.load(Ordering::Acquire)
                            || !matches!(child.try_wait(), Ok(None))
                        {
                            break;
                        }
                    }
                }
            } else {
                let _ = announce.send(Err(
                    "No se pudo capturar el audio de esta aplicación.".into()
                ));
            }
            drop(child.stdin.take());
            let _ = child.kill();
            let _ = child.wait();
        }
        Err(e) => {
            let _ = announce.send(Err(e));
        }
    }
    on_exit();
}
