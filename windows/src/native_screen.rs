use crate::{
    screen_encoder::{self, Settings},
    screen_preview::Preview,
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::Duration,
};
use tauri::{State, WebviewWindow, ipc::Channel};
use tokio::{
    io::AsyncWriteExt,
    sync::{Notify, mpsc, watch},
    task::JoinHandle,
    time::timeout,
};
use webrtc::{
    api::{
        APIBuilder, interceptor_registry::register_default_interceptors, media_engine::MediaEngine,
        setting_engine::SettingEngine,
    },
    ice_transport::ice_server::RTCIceServer,
    interceptor::registry::Registry,
    peer_connection::{
        RTCPeerConnection, configuration::RTCConfiguration,
        sdp::session_description::RTCSessionDescription,
    },
    rtp::{
        packetizer::{Packetizer, new_packetizer},
        sequence::new_random_sequencer,
    },
    rtp_transceiver::{
        RTCPFeedback,
        rtp_codec::{RTCRtpCodecCapability, RTCRtpCodecParameters, RTPCodecType},
    },
    track::track_local::{TrackLocalWriter, track_local_static_rtp::TrackLocalStaticRTP},
};

const MAX_ANSWER_SDP_BYTES: usize = 64 * 1024;

#[derive(Default)]
enum ScreenState {
    #[default]
    Idle,
    Starting {
        id: String,
        cancel: watch::Sender<bool>,
    },
    Active(Box<Session>),
}

#[derive(Default)]
pub struct NativeScreen(Arc<Mutex<ScreenState>>);

impl NativeScreen {
    /// Synchronously tear down active or starting native screen share on the
    /// WebView STA thread (e.g., WindowEvent::CloseRequested / RunEvent::Exit).
    pub fn shutdown_on_main_thread(&self) {
        let taken = {
            let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
            match std::mem::take(&mut *slot) {
                ScreenState::Idle => None,
                ScreenState::Starting { cancel, .. } => {
                    let _ = cancel.send(true);
                    None
                }
                ScreenState::Active(session) => Some(session),
            }
        };
        if let Some(session) = taken {
            session.preview.close_now();
            drop(session);
        }
    }

    /// Asynchronously tear down active or starting native screen share
    /// (e.g., before installing a desktop update).
    pub async fn shutdown_async(&self) {
        let taken = {
            let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
            match std::mem::take(&mut *slot) {
                ScreenState::Idle => None,
                ScreenState::Starting { cancel, .. } => {
                    let _ = cancel.send(true);
                    None
                }
                ScreenState::Active(session) => Some(session),
            }
        };
        if let Some(mut session) = taken {
            session.relay.abort();
            session.preview.close_async().await;
            if let Some(pc) = session.network.take() {
                let _ = timeout(Duration::from_secs(2), pc.close()).await;
            }
        }
    }
}

#[derive(Default)]
struct EncoderHealth {
    access_units: AtomicU64,
    key_frames_sent: AtomicU64,
    rtp_packets: AtomicU64,
    rtp_bytes: AtomicU64,
    pli: AtomicU64,
    fir: AtomicU64,
    refresh_commands: AtomicU64,
    target_kbps: AtomicU32,
    loss_256: AtomicU32,
}

struct Session {
    health: Arc<EncoderHealth>,
    id: String,
    network: Option<Arc<RTCPeerConnection>>,
    preview: Preview,
    relay: JoinHandle<()>,
    frames: Arc<AtomicU64>,
    dimensions: Arc<AtomicU32>,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.relay.abort();
        if let Some(pc) = self.network.take() {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = pc.close().await;
                });
            } else {
                tauri::async_runtime::spawn(async move {
                    let _ = pc.close().await;
                });
            }
        }
    }
}

struct StartGuard {
    state: Arc<Mutex<ScreenState>>,
    id: String,
    armed: bool,
}
impl Drop for StartGuard {
    fn drop(&mut self) {
        if self.armed {
            let mut slot = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(&*slot, ScreenState::Starting { id, .. } if id == &self.id) {
                *slot = ScreenState::Idle;
            }
        }
    }
}

fn validate_ice_servers(servers: &[RTCIceServer]) -> Result<(), String> {
    if servers.len() > 16 {
        return Err("Demasiados servidores ICE.".into());
    }
    let mut total_urls = 0usize;
    for server in servers {
        if server.urls.len() > 8 {
            return Err("Demasiadas direcciones ICE.".into());
        }
        for raw in &server.urls {
            total_urls += 1;
            if total_urls > 32 || raw.len() > 512 {
                return Err("Dirección ICE inválida.".into());
            }
            let lower = raw.trim().to_ascii_lowercase();
            if !(lower.starts_with("stun:")
                || lower.starts_with("stuns:")
                || lower.starts_with("turn:")
                || lower.starts_with("turns:"))
            {
                return Err("Esquema de servidor ICE inválido.".into());
            }
        }
    }
    Ok(())
}

fn is_h264_keyframe(bytes: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 < bytes.len() {
        if bytes[i] == 0 && bytes[i + 1] == 0 {
            let start = if bytes[i + 2] == 1 {
                Some(i + 3)
            } else if i + 4 < bytes.len() && bytes[i + 2] == 0 && bytes[i + 3] == 1 {
                Some(i + 4)
            } else {
                None
            };
            if let Some(pos) = start {
                if let Some(&header) = bytes.get(pos) {
                    let nal_type = header & 0x1f;
                    // Parameter sets describe the stream but cannot reset decoder references.
                    if nal_type == 5 {
                        return true;
                    }
                }
                i = pos;
                continue;
            }
        }
        i += 1;
    }
    false
}

const MAX_FRAME_QUEUE: usize = 12;

#[derive(Default)]
struct FrameQueue {
    frames: VecDeque<(u64, u32, Vec<u8>, bool)>,
    awaiting_keyframe: bool,
    closed: bool,
}

fn encoder_kbps(budget: u32) -> u32 {
    (budget * 86 / 100).max(128)
}

// A PLI also occurs on joins, decoder resets and a change of ICE path. Honor each
// coalesced refresh, but only use a sustained train as a downstream rate signal.
// RR loss continues to control the publisher-to-SFU hop independently.
#[derive(Default)]
struct RefreshTrain {
    last: Option<tokio::time::Instant>,
    requests: u8,
}

impl RefreshTrain {
    fn observe(&mut self, now: tokio::time::Instant) -> bool {
        if self
            .last
            .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(3))
        {
            self.requests = 0;
        }
        self.last = Some(now);
        self.requests += 1;
        if self.requests < 5 {
            return false;
        }
        self.requests = 0;
        true
    }
}

async fn peer(
    track: Arc<TrackLocalStaticRTP>,
    servers: Vec<RTCIceServer>,
    encoder_control: mpsc::Sender<u32>,
    maximum_kbps: u32,
    health: Arc<EncoderHealth>,
) -> Result<(Arc<RTCPeerConnection>, String), String> {
    let mut settings = SettingEngine::default();
    settings.set_include_loopback_candidate(true);
    settings.set_ice_timeouts(None, None, Some(Duration::from_secs(5)));
    let mut media = MediaEngine::default();
    media
        .register_codec(
            RTCRtpCodecParameters {
                capability: track.codec(),
                payload_type: 96,
                ..Default::default()
            },
            RTPCodecType::Video,
        )
        .map_err(|e| e.to_string())?;
    health
        .target_kbps
        .store(encoder_kbps(maximum_kbps), Ordering::Relaxed);
    let paced_rate = Arc::new(AtomicU32::new((maximum_kbps * 97 / 100).max(1)));
    let mut registry = Registry::new();
    registry.add(Box::new(crate::screen_pacer::ScreenPacer(
        paced_rate.clone(),
    )));
    let registry =
        register_default_interceptors(registry, &mut media).map_err(|e| e.to_string())?;
    let api = APIBuilder::new()
        .with_media_engine(media)
        .with_setting_engine(settings)
        .with_interceptor_registry(registry)
        .build();
    let pc = Arc::new(
        api.new_peer_connection(RTCConfiguration {
            ice_servers: servers,
            ..Default::default()
        })
        .await
        .map_err(|e| e.to_string())?,
    );
    let setup = async {
        let sender = pc.add_track(track).await?;
        let offer = pc.create_offer(None).await?;
        pc.set_local_description(offer).await?;
        let sdp = pc
            .local_description()
            .await
            .ok_or_else(|| std::io::Error::other("Falta la oferta WebRTC local."))?
            .sdp;
        tokio::spawn(async move {
            use webrtc::rtcp::payload_feedbacks::{
                full_intra_request::FullIntraRequest,
                picture_loss_indication::PictureLossIndication,
            };
            let mut last_refresh = None::<tokio::time::Instant>;
            let mut refresh_train = RefreshTrain::default();
            let mut target = maximum_kbps;
            let mut last_rate = tokio::time::Instant::now();
            let mut last_backoff = None::<tokio::time::Instant>;
            while let Ok((reports, _)) = sender.read_rtcp().await {
                let pli = reports
                    .iter()
                    .filter(|r| r.as_any().is::<PictureLossIndication>())
                    .count() as u64;
                let fir = reports
                    .iter()
                    .filter(|r| r.as_any().is::<FullIntraRequest>())
                    .count() as u64;
                health.pli.fetch_add(pli, Ordering::Relaxed);
                health.fir.fetch_add(fir, Ordering::Relaxed);
                let refresh = pli + fir > 0;
                if refresh && last_refresh.is_none_or(|t| t.elapsed() >= Duration::from_millis(350))
                {
                    if refresh_train.observe(tokio::time::Instant::now()) {
                        // Shrink the first recovery picture enough to get through a
                        // congested downlink. Leave time for its decoder to respond.
                        let next = if target >= maximum_kbps * 3 / 4
                            && last_backoff.is_none_or(|t| t.elapsed() >= Duration::from_secs(6))
                        {
                            target / 5
                        } else {
                            target / 2
                        };
                        target = next.max(target.min(512));
                        if encoder_control
                            .send(encoder_kbps(target))
                            .await
                            .is_err()
                        {
                            break;
                        }
                        health
                            .target_kbps
                            .store(encoder_kbps(target), Ordering::Relaxed);
                        paced_rate.store((target * 97 / 100).max(1), Ordering::Relaxed);
                        last_backoff = Some(tokio::time::Instant::now());
                    }
                    if encoder_control.send(0).await.is_err() {
                        break;
                    }
                    health.refresh_commands.fetch_add(1, Ordering::Relaxed);
                    last_refresh = Some(tokio::time::Instant::now());
                }
                if last_rate.elapsed() >= Duration::from_secs(1) {
                    let loss = reports
                        .iter()
                        .filter_map(|packet| {
                            packet
                                .as_any()
                                .downcast_ref::<webrtc::rtcp::receiver_report::ReceiverReport>()
                        })
                        .flat_map(|rr| &rr.reports)
                        .map(|report| report.fraction_lost)
                        .max();
                    if let Some(loss) = loss {
                        health.loss_256.store(u32::from(loss), Ordering::Relaxed);
                        let next = match loss {
                            13.. => (target * 3 / 4).max(maximum_kbps.min(256)),
                            5..=12 => (target * 9 / 10).max(maximum_kbps.min(256)),
                            0 if last_backoff
                                .is_none_or(|t| t.elapsed() >= Duration::from_secs(12)) =>
                            {
                                (target + (target / 10).max(20)).min(maximum_kbps)
                            }
                            _ => target,
                        };
                        if next != target {
                            health
                                .target_kbps
                                .store(encoder_kbps(next), Ordering::Relaxed);
                            paced_rate.store((next * 97 / 100).max(1), Ordering::Relaxed);
                            if encoder_control
                                .send(encoder_kbps(next))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                        target = next;
                        last_rate = tokio::time::Instant::now();
                    }
                }
            }
        });
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(sdp)
    }
    .await;
    match setup {
        Ok(sdp) => Ok((pc, sdp)),
        Err(e) => {
            let _ = pc.close().await;
            Err(e.to_string())
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn prepare_native_screen(
    window: WebviewWindow,
    id: String,
    width: u32,
    fps: u32,
    kbps: u32,
    codec: String,
    window_id: Option<String>,
    monitor_id: Option<String>,
    ice_servers: Value,
    ended: Channel<String>,
    state: State<'_, NativeScreen>,
) -> Result<Value, String> {
    if !matches!(codec.as_str(), "video/H264" | "video/AV1") {
        return Err("Códec nativo incompatible.".into());
    }
    let servers: Vec<RTCIceServer> =
        serde_json::from_value(ice_servers).map_err(|e| e.to_string())?;
    validate_ice_servers(&servers)?;
    let selected_window = window_id
        .as_deref()
        .map(|id| {
            let hwnd = id.parse::<usize>().map_err(|_| "Ventana inválida.")?;
            let owner = window_owner(hwnd);
            if owner == 0 {
                Err("La ventana se cerró.")
            } else {
                Ok((hwnd, owner))
            }
        })
        .transpose()?;
    let texture_only = codec == "video/AV1";
    if !(128..=20000).contains(&kbps) {
        return Err("Bitrate de pantalla inválido.".into());
    }
    let frame_height = screen_encoder::frame_height(width).ok_or("Resolución inválida.")?;
    let monitor = crate::displays::resolve(monitor_id.as_deref())?;

    let (cancel_tx, mut cancel_rx) = watch::channel(false);
    {
        let mut slot = state.0.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(&*slot, ScreenState::Idle) {
            return Err("Ya hay una pantalla nativa en curso.".into());
        }
        *slot = ScreenState::Starting {
            id: id.clone(),
            cancel: cancel_tx,
        };
    }
    let mut start_guard = StartGuard {
        state: state.0.clone(),
        id: id.clone(),
        armed: true,
    };

    let mut encoder = screen_encoder::start(
        &Settings {
            width,
            fps,
            // Leave room for packet headers and keyframe bursts below the selected ceiling.
            kbps: encoder_kbps(kbps),
            texture_only,
            window: selected_window.map(|(hwnd, _)| hwnd),
            monitor,
        },
        &mut cancel_rx,
    )
    .await?;

    if *cancel_rx.borrow() {
        let _ = encoder.child.kill().await;
        return Err("Captura cancelada.".into());
    }

    let preview = match Preview::open(
        window,
        id.clone(),
        encoder.child.id().ok_or("El codificador terminó.")?,
        encoder.texture,
        encoder.adapter,
        fps,
    )
    .await
    {
        Ok(p) => p,
        Err(e) => {
            let _ = encoder.child.kill().await;
            return Err(e);
        }
    };

    if *cancel_rx.borrow() {
        preview.close_async().await;
        let _ = encoder.child.kill().await;
        return Err("Captura cancelada.".into());
    }

    let closed_window = async move {
        if let Some((hwnd, owner)) = selected_window {
            while window_owner(hwnd) == owner {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        } else {
            std::future::pending::<()>().await;
        }
    };

    if texture_only {
        let backend = encoder.backend;
        let state_ref = state.0.clone();
        let session_id = id.clone();
        let relay = tokio::spawn(async move {
            let _job = encoder._job;
            let reason = tokio::select! {
                _ = encoder.child.wait() => "Se interrumpió la captura de pantalla.",
                _ = closed_window => "La ventana compartida se cerró.",
            };
            let _ = encoder.child.kill().await;
            let _ = ended.send(reason.into());
            let mut slot = state_ref.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(&*slot, ScreenState::Active(s) if s.id == session_id) {
                *slot = ScreenState::Idle;
            }
        });
        let session = Session {
            id: id.clone(),
            network: None,
            health: Arc::default(),
            preview,
            relay,
            frames: Arc::new(AtomicU64::new(0)),
            dimensions: Arc::default(),
        };
        let rejected = {
            let mut slot = state.0.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(&*slot, ScreenState::Starting { id: cur, .. } if cur == &id)
                && !*cancel_rx.borrow()
            {
                *slot = ScreenState::Active(Box::new(session));
                start_guard.armed = false;
                None
            } else {
                Some(session)
            }
        };
        if let Some(session) = rejected {
            session.relay.abort();
            session.preview.close_async().await;
            return Err("Captura cancelada.".into());
        }
        return Ok(json!({"backend":backend,"textureOnly":true}));
    }

    let capability = RTCRtpCodecCapability {
        mime_type: codec,
        clock_rate: 90000,
        sdp_fmtp_line: {
            // H.264 limits apply to 16x16 macroblocks, including padded edge pixels.
            let blocks = width.div_ceil(16) * frame_height.div_ceil(16);
            let rate = blocks * fps;
            let level = if rate > 983_040 {
                0x34
            } else if blocks > 22_080 || rate > 589_824 {
                0x33
            } else if blocks > 8_704 || rate > 522_240 {
                0x32
            } else if blocks > 8_192 || rate > 245_760 {
                0x2a
            } else if blocks > 5120 {
                0x28
            } else if rate > 108_000 || kbps > 14_000 {
                0x20
            } else {
                0x1f
            };
            format!(
                "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e0{level:02x}"
            )
        },
        rtcp_feedback: vec![
            RTCPFeedback {
                typ: "nack".into(),
                parameter: String::new(),
            },
            RTCPFeedback {
                typ: "nack".into(),
                parameter: "pli".into(),
            },
        ],
        ..Default::default()
    };
    let mut packetizer = new_packetizer(
        1200,
        0,
        0,
        capability
            .payloader_for_codec()
            .map_err(|e| e.to_string())?,
        Box::new(new_random_sequencer()),
        capability.clock_rate,
    );
    let track = Arc::new(TrackLocalStaticRTP::new(
        capability,
        "screen".into(),
        "desktop".into(),
    ));
    let mut control = encoder
        .child
        .stdin
        .take()
        .ok_or("Falta el control del codificador.")?;
    let (control_tx, mut control_rx) = mpsc::channel::<u32>(32);
    let control_writer = tokio::spawn(async move {
        while let Some(cmd) = control_rx.recv().await {
            if control.write_u32_le(cmd).await.is_err() {
                break;
            }
        }
    });
    let health = Arc::<EncoderHealth>::default();
    let (network, offer) = match peer(track.clone(), servers, control_tx.clone(), kbps, health.clone()).await {
        Ok(res) => res,
        Err(e) => {
            control_writer.abort();
            preview.close_async().await;
            let _ = encoder.child.kill().await;
            return Err(e);
        }
    };
    if *cancel_rx.borrow() {
        control_writer.abort();
        let _ = network.close().await;
        preview.close_async().await;
        let _ = encoder.child.kill().await;
        return Err("Captura cancelada.".into());
    }
    let notify = ended.clone();
    network.on_peer_connection_state_change(Box::new(move |state| {
        if state == webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState::Failed {
            let _ = notify.send("Se perdió la conexión de la pantalla.".into());
        }
        Box::pin(async {})
    }));
    let frames = Arc::new(AtomicU64::new(0));
    let count = frames.clone();
    let dimensions = Arc::new(AtomicU32::new(0));
    let encoded_size = dimensions.clone();
    let telemetry = health.clone();
    let backend = encoder.backend;
    let state_ref = state.0.clone();
    let session_id = id.clone();
    let pc_for_relay = network.clone();
    let relay = tokio::spawn(async move {
        let mut encoder_output = encoder.output;
        let mut encoder_child = encoder.child;
        let _job = encoder._job;
        let queue = Arc::new(Mutex::new(FrameQueue::default()));
        let wake = Arc::new(Notify::new());
        let cap_queue = queue.clone();
        let cap_wake = wake.clone();
        let cap_telemetry = telemetry.clone();
        let cap_control = control_tx.clone();
        let capture = async move {
            while let Ok((micros, size, bytes)) = screen_encoder::read_sample(&mut encoder_output).await
            {
                cap_telemetry.access_units.fetch_add(1, Ordering::Relaxed);
                let key = is_h264_keyframe(&bytes);
                let mut need_refresh = false;
                {
                    let mut q = cap_queue.lock().unwrap_or_else(|e| e.into_inner());
                    if q.closed {
                        break;
                    }
                    if key {
                        // A new IDR starts an independent GOP. If we were recovering from
                        // congestion or backed up, jump straight to it cleanly.
                        if q.awaiting_keyframe || q.frames.len() >= MAX_FRAME_QUEUE {
                            q.frames.clear();
                        }
                        q.awaiting_keyframe = false;
                        q.frames.push_back((micros, size, bytes, true));
                    } else if q.awaiting_keyframe {
                        // Never emit orphaned P-frames whose reference was dropped.
                    } else if q.frames.len() >= MAX_FRAME_QUEUE {
                        // Genuine congestion: stop pushing dependent P-frames and request
                        // a clean IDR instead of dropping an intermediate P-frame.
                        q.awaiting_keyframe = true;
                        need_refresh = true;
                    } else {
                        q.frames.push_back((micros, size, bytes, false));
                    }
                }
                if need_refresh && cap_control.try_send(0).is_ok() {
                    cap_telemetry
                        .refresh_commands
                        .fetch_add(1, Ordering::Relaxed);
                }
                cap_wake.notify_one();
            }
            {
                let mut q = cap_queue.lock().unwrap_or_else(|e| e.into_inner());
                q.closed = true;
            }
            cap_wake.notify_one();
        };
        let pub_queue = queue.clone();
        let pub_wake = wake.clone();
        let pub_control = control_tx.clone();
        let publish = async move {
            let mut capture_origin = None;
            let mut paused_gap = false;
            let mut paused_refresh_sent = false;
            loop {
                let next = {
                    let mut q = pub_queue.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(frame) = q.frames.pop_front() {
                        Some(frame)
                    } else if q.closed {
                        break;
                    } else {
                        None
                    }
                };
                let Some((micros, size, bytes, is_key)) = next else {
                    pub_wake.notified().await;
                    continue;
                };
                if track.all_binding_paused().await {
                    paused_gap = true;
                    paused_refresh_sent = false;
                    continue;
                }
                if paused_gap {
                    if !is_key {
                        if !paused_refresh_sent {
                            paused_refresh_sent = pub_control.try_send(0).is_ok();
                        }
                        continue;
                    }
                    paused_gap = false;
                    paused_refresh_sent = false;
                }
                let first = *capture_origin.get_or_insert(micros);
                let ticks = (micros.saturating_sub(first) * 90 / 1000) as u32;
                let Ok(packets) = packetizer.packetize(&bytes.into(), 0) else {
                    return "Falló la preparación de los paquetes RTP de pantalla.";
                };
                let n_packets = packets.len() as u64;
                let mut payload_bytes = 0;
                let mut idr = false;
                for mut packet in packets {
                    // Single NAL or the first FU-A fragment of an H.264 IDR.
                    if let Some(&header) = packet.payload.first() {
                        idr |= header & 31 == 5
                            || (header & 31 == 28
                                && packet.payload.get(1).is_some_and(|fu| fu & 0x9f == 0x85));
                    }
                    payload_bytes += packet.payload.len() as u64;
                    packet.header.timestamp = packet.header.timestamp.wrapping_add(ticks);
                    if track.write_rtp(&packet).await.is_err() {
                        return "Se interrumpió el envío RTP de pantalla.";
                    }
                }
                telemetry
                    .rtp_bytes
                    .fetch_add(payload_bytes, Ordering::Relaxed);
                telemetry
                    .rtp_packets
                    .fetch_add(n_packets, Ordering::Relaxed);
                telemetry
                    .key_frames_sent
                    .fetch_add(u64::from(idr), Ordering::Relaxed);
                count.fetch_add(1, Ordering::Relaxed);
                encoded_size.store(size, Ordering::Relaxed);
            }
            "Finalizó la cola de video de pantalla."
        };
        let reason = tokio::select! {
            _ = capture => "Se interrumpió la lectura del codificador de pantalla.",
            reason = publish => reason,
            _ = encoder_child.wait() => "El proceso de captura de pantalla terminó.",
            _ = closed_window => "La ventana compartida se cerró."
        };
        let _ = encoder_child.kill().await;
        control_writer.abort();
        let _ = pc_for_relay.close().await;
        let _ = ended.send(reason.to_owned());
        let mut slot = state_ref.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(&*slot, ScreenState::Active(s) if s.id == session_id) {
            *slot = ScreenState::Idle;
        }
    });
    let session = Session {
        id: id.clone(),
        network: Some(network),
        health,
        preview,
        relay,
        frames,
        dimensions,
    };
    let rejected = {
        let mut slot = state.0.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(&*slot, ScreenState::Starting { id: cur, .. } if cur == &id)
            && !*cancel_rx.borrow()
        {
            *slot = ScreenState::Active(Box::new(session));
            start_guard.armed = false;
            None
        } else {
            Some(session)
        }
    };
    if let Some(mut session) = rejected {
        session.relay.abort();
        session.preview.close_async().await;
        if let Some(pc) = session.network.take() {
            let _ = pc.close().await;
        }
        return Err("Captura cancelada.".into());
    }
    Ok(json!({"offer":offer,"backend":backend}))
}

#[tauri::command]
pub async fn connect_native_screen(
    id: String,
    answer: String,
    state: State<'_, NativeScreen>,
) -> Result<(), String> {
    if answer.len() > MAX_ANSWER_SDP_BYTES {
        return Err("Respuesta WebRTC demasiado grande.".into());
    }
    let network = {
        let slot = state.0.lock().unwrap_or_else(|e| e.into_inner());
        let ScreenState::Active(s) = &*slot else {
            return Err("La captura terminó.".into());
        };
        if s.id != id {
            return Err("La captura terminó.".into());
        }
        s.network
            .clone()
            .ok_or("La transmisión usa el transporte de la llamada.")?
    };
    let answer = RTCSessionDescription::answer(answer).map_err(|e| e.to_string())?;
    network
        .set_remote_description(answer)
        .await
        .map_err(|e| e.to_string())?;
    timeout(Duration::from_secs(8), async {
        use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState::*;
        loop {
            match network.connection_state() {
                Connected => return Ok(()),
                Failed | Closed => return Err("Falló la conexión WebRTC nativa.".to_owned()),
                _ => (),
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .map_err(|_| "La conexión WebRTC nativa no respondió.".to_owned())?
}

#[tauri::command]
pub async fn native_screen_stats(
    id: String,
    state: State<'_, NativeScreen>,
) -> Result<Value, String> {
    let (pc, frames, size, h) = {
        let slot = state.0.lock().unwrap_or_else(|e| e.into_inner());
        let ScreenState::Active(s) = &*slot else {
            return Err("La captura terminó.".into());
        };
        if s.id != id {
            return Err("La captura terminó.".into());
        }
        (
            s.network
                .clone()
                .ok_or("La transmisión usa el transporte de la llamada.")?,
            s.frames.load(Ordering::Relaxed),
            s.dimensions.load(Ordering::Relaxed),
            s.health.clone(),
        )
    };
    Ok(
        json!({"reports":pc.get_stats().await.reports,"frames":frames,"width":size & 0xffff,"height":size >> 16,"health":{
            "captured":h.access_units.load(Ordering::Relaxed),"targetKbps":h.target_kbps.load(Ordering::Relaxed),
            "keyFramesSent":h.key_frames_sent.load(Ordering::Relaxed),"refreshCommands":h.refresh_commands.load(Ordering::Relaxed),
            "bytes":h.rtp_bytes.load(Ordering::Relaxed),"packets":h.rtp_packets.load(Ordering::Relaxed),
            "pli":h.pli.load(Ordering::Relaxed),"fir":h.fir.load(Ordering::Relaxed),"loss256":h.loss_256.load(Ordering::Relaxed)}}),
    )
}

#[tauri::command]
pub async fn stop_native_screen(id: String, state: State<'_, NativeScreen>) -> Result<(), String> {
    let session = {
        let mut slot = state.0.lock().unwrap_or_else(|e| e.into_inner());
        match &*slot {
            ScreenState::Starting { id: cur, cancel } if cur == &id => {
                let _ = cancel.send(true);
                *slot = ScreenState::Idle;
                return Ok(());
            }
            ScreenState::Active(s) if s.id == id => match std::mem::take(&mut *slot) {
                ScreenState::Active(s) => s,
                _ => unreachable!(),
            },
            _ => return Ok(()),
        }
    };
    let mut session = session;
    session.relay.abort();
    session.preview.close_async().await;
    if let Some(pc) = session.network.take() {
        let _ = pc.close().await;
    }
    Ok(())
}

fn window_owner(hwnd: usize) -> u32 {
    let mut pid = 0;
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(hwnd as _, &mut pid)
    };
    pid
}
