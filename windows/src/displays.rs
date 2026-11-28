use windows_sys::Win32::{
    Foundation::{LPARAM, RECT},
    Graphics::Gdi::*,
};

pub fn bounds(handle: usize) -> Option<RECT> {
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let found = unsafe { GetMonitorInfoW(handle as _, &mut info) };
    (found != 0).then_some(info.rcMonitor)
}
pub fn resolve(id: Option<&str>) -> Result<Option<usize>, String> {
    id.map(|id| {
        id.parse::<usize>()
            .ok()
            .filter(|h| bounds(*h).is_some())
            .ok_or_else(|| "El monitor seleccionado se desconectó.".into())
    })
    .transpose()
}
#[tauri::command]
pub fn capture_monitors() -> Vec<(String, String)> {
    unsafe extern "system" fn visit(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> i32 {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of_val(&info) as u32;
        if unsafe { GetMonitorInfoW(m, &mut info.monitorInfo) } != 0 {
            let len = info
                .szDevice
                .iter()
                .position(|n| *n == 0)
                .unwrap_or(info.szDevice.len());
            let name = String::from_utf16_lossy(&info.szDevice[..len]);
            let r = info.monitorInfo.rcMonitor;
            let label = if info.monitorInfo.dwFlags & 1 != 0 {
                "Monitor principal".to_string()
            } else {
                format!("Monitor {}", name.trim_start_matches(r"\\.\DISPLAY"))
            };
            unsafe { &mut *(data as *mut Vec<(bool, String, String)>) }.push((
                info.monitorInfo.dwFlags & 1 == 0,
                (m as usize).to_string(),
                format!("{label} · {} × {}", r.right - r.left, r.bottom - r.top),
            ));
        }
        1
    }
    let mut monitors: Vec<(bool, String, String)> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(visit),
            &mut monitors as *mut _ as LPARAM,
        );
    }
    monitors.sort_by_key(|m| m.0);
    monitors
        .into_iter()
        .map(|(_, id, label)| (id, label))
        .collect()
}
