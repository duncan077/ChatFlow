use std::{
    cell::RefCell,
    ptr::{null, null_mut},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tauri::State;
thread_local! { static ASPECT: std::cell::Cell<(i32,i32)> = const { std::cell::Cell::new((16,9)) }; }
use windows_sys::Win32::{
    Foundation::{ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::*,
    UI::WindowsAndMessaging::*,
};

const INK_CLASS: &[u16] = &[
    b'P' as u16,
    b'r' as u16,
    b'i' as u16,
    b'v' as u16,
    b'a' as u16,
    b't' as u16,
    b'e' as u16,
    b'C' as u16,
    b'h' as u16,
    b'a' as u16,
    b't' as u16,
    b'I' as u16,
    b'n' as u16,
    b'k' as u16,
    b'O' as u16,
    b'v' as u16,
    b'e' as u16,
    b'r' as u16,
    b'l' as u16,
    b'a' as u16,
    b'y' as u16,
    0,
];

fn ensure_window_class() -> bool {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    *REGISTERED.get_or_init(|| unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(paint),
            lpszClassName: INK_CLASS.as_ptr(),
            ..Default::default()
        };
        RegisterClassW(&wc) != 0 || GetLastError() == ERROR_CLASS_ALREADY_EXISTS
    })
}

// Points are normalized to the shared picture. Windows only receives visible
// lines; the presenter and all viewers use the same server expiry times.
type Line = (u32, u8, Vec<[u16; 2]>);
type Scene = Vec<Line>;
thread_local! {static INK:RefCell<Scene>=const{RefCell::new(Vec::new())};}
unsafe extern "system" fn paint(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg != WM_PAINT {
        return unsafe { DefWindowProcW(hwnd, msg, w, l) };
    }
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(hwnd, &mut ps);
        if dc.is_null() {
            return 0;
        }
        let mut r = RECT::default();
        GetClientRect(hwnd, &mut r);
        FillRect(dc, &r, GetStockObject(BLACK_BRUSH) as _);
        if r.right > 0 && r.bottom > 0 {
            let (width, height) = ASPECT.get();
            let aw = i64::from(width.max(1));
            let ah = i64::from(height.max(1));
            let rw = i64::from(r.right);
            let rh = i64::from(r.bottom);
            let frame_width = rw.max(rh * aw / ah);
            let frame_height = rh.max(rw * ah / aw);
            INK.with_borrow(|scene| {
                for (color, stroke_width, points) in scene {
                    if points.len() < 2 {
                        continue;
                    }
                    let pen_width = (i64::from(*stroke_width) * rw / 1000)
                        .clamp(1, i64::from(i32::MAX)) as i32;
                    let pen = CreatePen(PS_SOLID, pen_width, *color);
                    if pen.is_null() {
                        continue;
                    }
                    let old = SelectObject(dc, pen);
                    let scaled: Vec<_> = points
                        .iter()
                        .map(|[x, y]| POINT {
                            x: (i64::from(*x) * frame_width / 1000 - (frame_width - rw) / 2)
                                .clamp(i64::from(i32::MIN), i64::from(i32::MAX))
                                as i32,
                            y: (i64::from(*y) * frame_height / 1000 - (frame_height - rh) / 2)
                                .clamp(i64::from(i32::MIN), i64::from(i32::MAX))
                                as i32,
                        })
                        .collect();
                    Polyline(dc, scaled.as_ptr(), scaled.len() as i32);
                    SelectObject(dc, old);
                    DeleteObject(pen);
                }
            });
        }
        EndPaint(hwnd, &ps);
    }
    0
}
struct Overlay {
    id: String,
    running: Arc<AtomicBool>,
    next: Arc<Mutex<Option<Scene>>>,
}
impl Drop for Overlay {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Release);
    }
}
#[derive(Default)]
pub struct DesktopInk(Mutex<Option<Overlay>>);

impl DesktopInk {
    pub fn shutdown(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

struct RunningGuard(Arc<AtomicBool>);
impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn run(
    target: Option<(usize, u32)>,
    monitor: Option<usize>,
    running: Arc<AtomicBool>,
    next: Arc<Mutex<Option<Scene>>>,
    aspect: (i32, i32),
    ready: std::sync::mpsc::Sender<bool>,
) {
    let _running_guard = RunningGuard(running.clone());
    ASPECT.set(aspect);
    if !ensure_window_class() {
        let _ = ready.send(false);
        return;
    }
    unsafe {
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            INK_CLASS.as_ptr(),
            null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        if hwnd.is_null() {
            let _ = ready.send(false);
            return;
        }
        if SetLayeredWindowAttributes(hwnd, 0, 255, LWA_COLORKEY) == 0 {
            DestroyWindow(hwnd);
            let _ = ready.send(false);
            return;
        }
        let _ = ready.send(true);
        let mut last = None;
        let mut visible = false;
        while running.load(Ordering::Acquire) {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&msg);
            }
            let mut bounds = RECT::default();
            let in_view = if let Some((raw, owner_pid)) = target {
                let source = raw as HWND;
                let mut current_pid = 0u32;
                if IsWindow(source) == 0
                    || GetWindowThreadProcessId(source, &mut current_pid) == 0
                    || current_pid != owner_pid
                {
                    break;
                }
                IsIconic(source) == 0
                    && GetForegroundWindow() == source
                    && GetWindowRect(source, &mut bounds) != 0
            } else if let Some(id) = monitor {
                let Some(rect) = crate::displays::bounds(id) else {
                    break;
                };
                bounds = rect;
                true
            } else {
                bounds.right = GetSystemMetrics(SM_CXSCREEN);
                bounds.bottom = GetSystemMetrics(SM_CYSCREEN);
                true
            };
            let fresh = next.lock().unwrap_or_else(|e| e.into_inner()).take();
            let changed = fresh.is_some();
            if let Some(lines) = fresh {
                INK.with_borrow_mut(|s| *s = lines);
            }
            let show = in_view && INK.with_borrow(|s| !s.is_empty());
            let rect = (
                bounds.left,
                bounds.top,
                bounds.right - bounds.left,
                bounds.bottom - bounds.top,
            );
            if show {
                if !visible || last != Some(rect) {
                    SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        rect.0,
                        rect.1,
                        rect.2,
                        rect.3,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                }
                if !visible || last != Some(rect) || changed {
                    InvalidateRect(hwnd, null(), 0);
                    UpdateWindow(hwnd);
                }
                last = Some(rect);
            } else if visible {
                ShowWindow(hwnd, SW_HIDE);
            }
            visible = show;
            std::thread::sleep(Duration::from_millis(40));
        }
        DestroyWindow(hwnd);
    }
}
#[tauri::command]
pub fn desktop_ink(
    id: String,
    window_id: Option<String>,
    monitor_id: Option<String>,
    lines: Option<Scene>,
    width: Option<u32>,
    state: State<DesktopInk>,
) -> Result<(), String> {
    let mut slot = state.0.lock().unwrap_or_else(|e| e.into_inner());
    let Some(scene) = lines else {
        if slot.as_ref().is_some_and(|s| s.id == id) {
            slot.take();
        }
        return Ok(());
    };
    if scene.len() > 80
        || scene.iter().any(|(_, w, p)| {
            *w == 0 || *w > 48 || p.len() > 128 || p.iter().flatten().any(|v| *v > 1000)
        })
    {
        return Err("Anotación inválida.".into());
    }
    if let Some(s) = slot
        .as_ref()
        .filter(|s| s.id == id && s.running.load(Ordering::Acquire))
    {
        *s.next.lock().unwrap_or_else(|e| e.into_inner()) = Some(scene);
        return Ok(());
    }
    // Drop any previous or dead overlay before creating a new one.
    slot.take();
    let target = if let Some(id) = window_id {
        if !crate::capture::capture_windows()
            .iter()
            .any(|(v, _)| v == &id)
        {
            return Err("La ventana se cerró.".into());
        }
        let hwnd: usize = id.parse().map_err(|_| "Ventana inválida.")?;
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd as HWND, &mut pid);
        }
        if pid == 0 {
            return Err("La ventana se cerró.".into());
        }
        Some((hwnd, pid))
    } else {
        None
    };
    let next = Arc::new(Mutex::new(Some(scene)));
    let running = Arc::new(AtomicBool::new(true));
    let overlay = Overlay {
        id,
        running: running.clone(),
        next: next.clone(),
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let monitor = crate::displays::resolve(monitor_id.as_deref())?;
    let width = width.unwrap_or(960);
    let height = crate::screen_encoder::frame_height(width).ok_or("Resolución inválida.")?;
    std::thread::spawn(move || {
        run(
            target,
            monitor,
            running,
            next,
            (width as i32, height as i32),
            tx,
        )
    });
    if rx.recv() != Ok(true) {
        return Err("Windows no pudo mostrar las anotaciones.".into());
    }
    *slot = Some(overlay);
    Ok(())
}
