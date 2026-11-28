use std::{
    sync::{Mutex, mpsc},
    time::Duration,
};
use tauri::{State, ipc::Channel};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
#[derive(Default)]
pub struct Shortcut(Mutex<Option<mpsc::Sender<()>>>);

impl Shortcut {
    pub fn shutdown(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

#[tauri::command]
pub fn set_background_shortcut(
    key: Option<u16>,
    modifiers: u8,
    events: Channel<bool>,
    state: State<'_, Shortcut>,
) -> Result<(), String> {
    let mut active = state.0.lock().unwrap_or_else(|e| e.into_inner());
    active.take();
    let Some(key) = key else {
        return Ok(());
    };
    if !(0x20..=0xfe).contains(&key) || modifiers > 15 {
        return Err("Atajo inválido.".into());
    }
    let (stop, ended) = mpsc::channel();
    *active = Some(stop);
    std::thread::spawn(move || {
        let down = |code: i32| unsafe { GetAsyncKeyState(code) < 0 };
        let mut previous = false;
        while ended.recv_timeout(Duration::from_millis(16)) == Err(mpsc::RecvTimeoutError::Timeout)
        {
            let pressed = down(i32::from(key))
                && (u8::from(down(17))
                    | (u8::from(down(18)) << 1)
                    | (u8::from(down(16)) << 2)
                    | (u8::from(down(91) || down(92)) << 3))
                    == modifiers;
            if pressed != previous && events.send(pressed).is_err() {
                break;
            }
            previous = pressed;
        }
    });
    Ok(())
}
