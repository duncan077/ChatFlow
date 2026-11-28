use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::{Arc, Mutex, mpsc};
use tauri::{State, ipc::Response};
use tokio::sync::{mpsc as queue, oneshot};

struct Stream {
    id: String,
    _stop: mpsc::Sender<()>,
    frames: Arc<tokio::sync::Mutex<queue::Receiver<Vec<u8>>>>,
}
#[derive(Default)]
pub struct Loopback(Arc<Mutex<Option<Stream>>>);

impl Loopback {
    pub fn shutdown(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

struct StartGuard {
    slot: Arc<Mutex<Option<Stream>>>,
    id: String,
    armed: bool,
}
impl Drop for StartGuard {
    fn drop(&mut self) {
        if self.armed {
            let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            if slot.as_ref().is_some_and(|s| s.id == self.id) {
                slot.take();
            }
        }
    }
}

fn run<T: cpal::SizedSample + Copy + 'static>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    tx: queue::Sender<Vec<u8>>,
    convert: fn(T) -> f32,
) -> Result<cpal::Stream, String> {
    let channels = config.channels as usize;
    if channels == 0 {
        return Err("El dispositivo de salida no tiene canales de audio.".into());
    }
    device
        .build_input_stream(
            config,
            move |data: &[T], _| {
                let mut bytes = Vec::with_capacity(data.len() / channels * 8);
                for frame in data.chunks_exact(channels) {
                    for sample in [frame[0], frame[1.min(channels - 1)]] {
                        bytes.extend_from_slice(&convert(sample).to_le_bytes());
                    }
                }
                let _ = tx.try_send(bytes);
            },
            |err| eprintln!("Windows audio: {err}"),
            None,
        )
        .map_err(|e| e.to_string())
}
#[tauri::command]
pub async fn start_loopback(
    id: String,
    window_id: Option<String>,
    state: State<'_, Loopback>,
) -> Result<u32, String> {
    let (stop, until) = mpsc::channel();
    let (tx, rx) = queue::channel(6);
    let (announce, started) = oneshot::channel();
    {
        let mut slot = state.0.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_some() {
            return Err("Ya se está compartiendo audio.".into());
        }
        *slot = Some(Stream {
            id: id.clone(),
            _stop: stop,
            frames: Arc::new(tokio::sync::Mutex::new(rx)),
        });
    }
    let mut guard = StartGuard {
        slot: state.0.clone(),
        id: id.clone(),
        armed: true,
    };
    let slot_ref = state.0.clone();
    let stream_id = id.clone();
    let on_exit = move || {
        let mut slot = slot_ref.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|s| s.id == stream_id) {
            slot.take();
        }
    };
    std::thread::spawn(move || {
        if let Some(window) = window_id {
            return crate::process_audio::capture(window, tx, until, announce, on_exit);
        }
        let open = || {
            let device = cpal::default_host()
                .default_output_device()
                .ok_or("No hay un dispositivo de salida.")?;
            let info = device.default_output_config().map_err(|e| e.to_string())?;
            let cfg = info.config();
            if cfg.channels == 0 {
                return Err("El dispositivo de salida no tiene canales de audio.".into());
            }
            let stream = match info.sample_format() {
                cpal::SampleFormat::F32 => run(&device, &cfg, tx, |x: f32| x),
                cpal::SampleFormat::I16 => run(&device, &cfg, tx, |x: i16| x as f32 / 32768.0),
                cpal::SampleFormat::I32 => run(&device, &cfg, tx, |x: i32| x as f32 / 2147483648.0),
                _ => Err("Formato de salida no compatible.".into()),
            }?;
            stream.play().map_err(|e| e.to_string())?;
            Ok::<_, String>((stream, cfg.sample_rate.0))
        };
        match open() {
            Ok((_stream, rate)) => {
                if announce.send(Ok(rate)).is_ok() {
                    let _ = until.recv();
                }
            }
            Err(e) => {
                let _ = announce.send(Err(e));
            }
        }
        on_exit();
    });
    let result = started
        .await
        .unwrap_or_else(|_| Err("No se pudo abrir el audio del equipo.".into()));
    if result.is_ok() {
        guard.armed = false;
    }
    result
}
#[tauri::command]
pub async fn loopback_frame(id: String, state: State<'_, Loopback>) -> Result<Response, String> {
    let rx = state
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .filter(|s| s.id == id)
        .ok_or("Audio detenido.")?
        .frames
        .clone();
    let mut rx = rx.lock().await;
    let bytes = rx.recv().await.ok_or("Se cerró la salida de audio.")?;
    Ok(Response::new(bytes))
}
#[tauri::command]
pub fn stop_loopback(id: String, state: State<'_, Loopback>) -> Result<(), String> {
    let mut slot = state.0.lock().unwrap_or_else(|e| e.into_inner());
    if slot.as_ref().is_some_and(|s| s.id == id) {
        slot.take();
    }
    Ok(())
}
