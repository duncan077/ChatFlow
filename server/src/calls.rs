use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result, anyhow, ensure};
use bytes::Bytes;
use mediasoup::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::hub::{Channel, Peer};
#[path = "screen_health.rs"]
mod screen_health;
use privatechat_protocol::CallTarget;
use tokio_util::sync::CancellationToken;

pub type MediaSlot = tokio::sync::Mutex<Option<Arc<Media>>>;

pub struct Media {
    port: u16,
    worker: Worker,
    server: WebRtcServer,
    ice_servers: Vec<Value>,
}

impl Media {
    pub async fn get_or_start(slot: &MediaSlot) -> Result<Arc<Self>> {
        let mut guard = slot.lock().await;
        if let Some(media) = guard.as_ref() {
            if !media.worker.closed() {
                return Ok(media.clone());
            }
            *guard = None;
        }
        let media = Arc::new(Self::start().await?);
        *guard = Some(media.clone());
        Ok(media)
    }

    async fn start() -> Result<Self> {
        let ip = std::env::var("PRIVATECHAT_MEDIA_IP")
            .unwrap_or_else(|_| "127.0.0.1".into())
            .parse()?;
        let port = std::env::var("PRIVATECHAT_MEDIA_PORT")
            .unwrap_or_else(|_| "7811".into())
            .parse()?;
        let announced_address = std::env::var("PRIVATECHAT_MEDIA_ANNOUNCE").ok();
        let ice_servers = serde_json::from_str(
            &std::env::var("PRIVATECHAT_ICE_SERVERS").unwrap_or_else(|_| "[]".into()),
        )?;
        let listen = |protocol| ListenInfo {
            protocol,
            ip,
            announced_address: announced_address.clone(),
            expose_internal_ip: false,
            port: Some(port),
            port_range: None,
            flags: None,
            send_buffer_size: None,
            recv_buffer_size: (protocol == Protocol::Udp).then_some(2 * 1024 * 1024),
        };
        let worker = WorkerManager::new()
            .create_worker(WorkerSettings::default())
            .await?;
        let infos =
            WebRtcServerListenInfos::new(listen(Protocol::Udp)).insert(listen(Protocol::Tcp));
        let server = worker
            .create_webrtc_server(WebRtcServerOptions::new(infos))
            .await?;
        Ok(Self {
            port,
            worker,
            server,
            ice_servers,
        })
    }

    async fn create_router(&self) -> Result<Router> {
        let codecs = serde_json::from_str(include_str!("codecs.json"))?;
        Ok(self
            .worker
            .create_router(RouterOptions::new(codecs))
            .await?)
    }

    pub async fn check() -> Result<()> {
        let media = Self::start().await?;
        let _router = media.create_router().await?;
        Ok(())
    }

    async fn room(&self, channel: Arc<Channel>, id: CallTarget) -> Result<Arc<CallRoom>> {
        let mut slot = channel.call.lock().await;
        if let Some(room) = slot.upgrade() {
            if !room.router.closed() {
                return Ok(room);
            }
        }
        let router = self.create_router().await?;
        let room = Arc::new(CallRoom {
            id,
            router,
            channel: channel.clone(),
            state: Mutex::default(),
        });
        *slot = Arc::downgrade(&room);
        Ok(room)
    }
}

#[derive(Clone, Copy, Hash, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Microphone,
    Camera,
    Screen,
    ScreenAudio,
}

impl Source {
    fn kind(self) -> MediaKind {
        match self {
            Self::Microphone | Self::ScreenAudio => MediaKind::Audio,
            Self::Camera | Self::Screen => MediaKind::Video,
        }
    }
}

#[derive(Deserialize)]
#[serde(
    tag = "name",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Action {
    SoundList {
        before: Option<u32>,
    },
    SoundData {
        id: u32,
    },
    CreateSound {
        title: String,
        icon: String,
        audio: String,
    },
    PlaySound {
        id: u32,
    },
    MuteSounds {
        sender: u32,
        muted: bool,
    },
    Join,
    Leave,
    Connect {
        sending: bool,
        dtls_parameters: DtlsParameters,
    },
    Publish {
        source: Source,
        rtp_parameters: RtpParameters,
    },
    PublishNativeScreen {
        dtls_parameters: DtlsParameters,
        rtp_parameters: RtpParameters,
    },
    Stop {
        source: Source,
    },
    Consume {
        producer_id: ProducerId,
        rtp_capabilities: RtpCapabilities,
    },
    ScreenHealth {
        producer_id: ProducerId,
        consumer_id: Option<ConsumerId>,
        event: screen_health::Event,
        counters: screen_health::Counters,
    },
    Resume {
        consumer_id: ConsumerId,
    },
    Unconsume {
        producer_id: ProducerId,
    },
    Annotate {
        producer_id: ProducerId,
        points: Vec<[u16; 2]>,
        #[serde(default)]
        tool: crate::ink::Tool,
        #[serde(default = "crate::ink::yellow")]
        color: String,
        #[serde(default = "crate::ink::normal_width")]
        width: u8,
    },
    AnnotationState {
        producer_id: ProducerId,
    },
    AnnotationControl {
        producer_id: ProducerId,
        operation: String,
    },
    Moderate {
        participant: Uuid,
        operation: Moderation,
        destination: Option<u32>,
    },
}

use crate::protocol::Moderation;

struct Track(Producer, Option<crate::ink::Sheet>);
impl Serialize for Track {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.id().serialize(serializer)
    }
}

#[derive(Serialize)]
struct Member {
    username: String,
    display_name: Option<String>,
    avatar: Option<String>,
    account: u32,
    rank: u32,
    #[serde(skip)]
    sound_mutes: HashSet<u32>,
    tracks: HashMap<Source, Track>,
    #[serde(skip)]
    screen_health: Option<(ProducerId, Value)>,
    #[serde(skip)]
    ended: CancellationToken,
    #[serde(skip)]
    peer: Peer,
}

#[derive(Default)]
struct Roster {
    members: HashMap<Uuid, Member>,
    silenced: HashSet<u32>,
    excluded: HashSet<u32>,
}

#[derive(Serialize)]
struct VoicePerson<'a> {
    account: u32,
    username: &'a str,
    name: Option<&'a str>,
    avatar: Option<&'a str>,
    rank: u32,
    muted: bool,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum VoiceUpdate<'a> {
    CallPresence {
        room: &'a CallTarget,
        count: usize,
        people: Vec<VoicePerson<'a>>,
        revision: u64,
    },
    CallRoster {
        room: &'a CallTarget,
        members: HashMap<&'a Uuid, &'a Member>,
        silenced: &'a HashSet<u32>,
    },
}

impl VoiceUpdate<'_> {
    fn frame(&self) -> Result<Bytes> {
        let mut bytes = Vec::new();
        // Clients use UUID strings as keys for participants and media producers.
        self.serialize(
            &mut rmp_serde::Serializer::new(&mut bytes)
                .with_struct_map()
                .with_human_readable(),
        )?;
        Ok(bytes.into())
    }
}

pub struct CallRoom {
    channel: Arc<Channel>,
    id: CallTarget,
    router: Router,
    state: Mutex<Roster>,
}

impl CallRoom {
    // Roster changes are small and infrequent. Serialize once under the room lock
    // so join, publish and disconnect snapshots cannot reach peers out of order.
    fn update(
        &self,
        publish_presence: bool,
        change: impl FnOnce(&mut Roster) -> Result<()>,
    ) -> Result<()> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        change(&mut state)?;
        if publish_presence && matches!(self.id, CallTarget::Room(_)) {
            // One entry per account, even when it has joined on several devices.
            let mut users = std::collections::BTreeMap::new();
            for m in state.members.values().filter(|m| !m.ended.is_cancelled()) {
                users.entry(m.account).or_insert(m);
            }
            let people: Vec<_> = users
                .into_values()
                .map(|m| VoicePerson {
                    account: m.account,
                    username: &m.username,
                    name: m.display_name.as_deref(),
                    avatar: m.avatar.as_deref(),
                    rank: m.rank,
                    muted: state.silenced.contains(&m.account),
                })
                .collect();
            let count = people.len();
            self.channel
                .callers
                .store(count, std::sync::atomic::Ordering::Relaxed);
            let mut cached = self
                .channel
                .presence
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            cached.0 += 1;
            let frame = VoiceUpdate::CallPresence {
                room: &self.id,
                count,
                people,
                revision: cached.0,
            }
            .frame()?;
            cached.1 = Some(frame.clone());
            drop(cached);
            self.channel.publish(frame, None);
        }
        let active: HashMap<&Uuid, &Member> = state
            .members
            .iter()
            .filter(|(_, m)| !m.ended.is_cancelled())
            .collect();
        if !active.is_empty() {
            let frame = VoiceUpdate::CallRoster {
                room: &self.id,
                members: active.clone(),
                silenced: &state.silenced,
            }
            .frame()?;
            for m in active.values() {
                m.peer.deliver(frame.clone());
            }
        }
        Ok(())
    }
    pub fn enforce_media_settings(&self) -> Result<()> {
        self.update(false, |state| {
            for member in state.members.values_mut() {
                member.tracks.retain(|source, _| {
                    self.channel
                        .permits_media(source.kind() == MediaKind::Audio)
                });
            }
            Ok(())
        })
    }
    pub fn refresh_profile(&self, profile: &crate::store::VoiceProfile) -> Result<()> {
        if !self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .members
            .values()
            .any(|m| m.account == profile.account)
        {
            return Ok(());
        }
        self.update(true, |state| {
            for m in state
                .members
                .values_mut()
                .filter(|m| m.account == profile.account)
            {
                m.rank = profile.rank;
                m.display_name.clone_from(&profile.name);
                m.avatar.clone_from(&profile.avatar);
            }
            Ok(())
        })
    }
    fn participant_account(&self, participant: Uuid) -> Result<u32> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .members
            .get(&participant)
            .filter(|m| !m.ended.is_cancelled())
            .context("El participante ya salió.")?
            .account)
    }
    pub async fn moderate(
        &self,
        pool: &sqlx::MySqlPool,
        subscription: &crate::hub::Subscription,
        actor: u32,
        target: u32,
        operation: Moderation,
        destination: Option<u32>,
    ) -> Result<()> {
        ensure!(
            matches!(self.id, CallTarget::Room(_)),
            "La moderación corresponde a llamadas de sala."
        );
        ensure!(
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .members
                .values()
                .any(|m| m.account == target && !m.ended.is_cancelled()),
            "El participante ya salió."
        );
        ensure!(
            crate::roles::can_moderate_target(
                pool,
                actor,
                target,
                crate::protocol::perms::MODERATE_MEMBERS
            )
            .await?,
            "Permisos insuficientes."
        );
        if matches!(operation, Moderation::Move) {
            let id = destination.context("Elegí una sala de destino.")?;
            let dest = subscription.access(&id).context("Sin acceso al destino.")?;
            ensure!(
                self.id != CallTarget::Room(id)
                    && dest.voice.load(std::sync::atomic::Ordering::Acquire),
                "Elegí otra sala de voz."
            );
            let allowed: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pc_members WHERE account_id=? AND room_id=?)",
            )
            .bind(target)
            .bind(id)
            .fetch_one(pool)
            .await?;
            let dest_perms = crate::roles::room_permissions(pool, target, id).await?;
            let need = crate::protocol::perms::VIEW_CHANNEL | crate::protocol::perms::CONNECT_VOICE;
            ensure!(
                allowed && (dest_perms & need) == need,
                "El participante no tiene acceso al destino."
            );
            if let Some(room) = dest.call.lock().await.upgrade() {
                ensure!(
                    !room
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .excluded
                        .contains(&target),
                    "El participante fue expulsado del destino."
                );
            }
        }
        self.update(true, |state| {
            ensure!(
                state
                    .members
                    .values()
                    .any(|m| m.account == target && !m.ended.is_cancelled()),
                "El participante ya salió."
            );
            match operation {
                Moderation::Unmute => {
                    state.silenced.remove(&target);
                }
                Moderation::Mute => {
                    state.silenced.insert(target);
                    for m in state.members.values_mut().filter(|m| m.account == target) {
                        m.tracks
                            .retain(|source, _| source.kind() != MediaKind::Audio);
                    }
                }
                Moderation::Kick | Moderation::Disconnect | Moderation::Move => {
                    let event_type = match operation {
                        Moderation::Kick => {
                            state.excluded.insert(target);
                            "call_kicked"
                        }
                        Moderation::Move => "call_moved",
                        _ => "call_disconnected",
                    };
                    for m in state.members.values_mut().filter(|m| m.account == target) {
                        m.tracks.clear();
                        m.ended.cancel();
                        let event =
                            json!({"type":event_type,"room":self.id,"destination":destination});
                        m.peer.deliver(rmp_serde::to_vec_named(&event)?.into());
                    }
                }
            }
            Ok(())
        })?;
        Ok(())
    }

    pub fn close(&self, account: Option<u32>) {
        let _ = self.update(true, |state| {
            for member in state
                .members
                .values_mut()
                .filter(|m| account.is_none_or(|a| a == m.account))
            {
                member.tracks.clear();
                member.ended.cancel();
                let frame = json!({"type":"call_kicked","room":self.id});
                member.peer.deliver(
                    rmp_serde::to_vec_named(&frame)
                        .expect("serializable event")
                        .into(),
                );
            }
            Ok(())
        });
    }

    fn has_remote_track(&self, own: Uuid, producer: ProducerId) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .members
            .iter()
            .any(|(id, m)| *id != own && m.tracks.values().any(|p| p.0.id() == producer))
    }
}

pub struct Caller<'a> {
    pub room: CallTarget,
    pub peer: &'a Peer,
    pub username: &'a str,
    pub session: &'a str,
    pub subscription: &'a crate::hub::Subscription,
    pub ended: CancellationToken,
    pub direct: Option<(Arc<Mutex<crate::direct::Book>>, Uuid)>,
    pub pool: &'a sqlx::MySqlPool,
}

struct Participation {
    ended: CancellationToken,
    direct: Option<(Arc<Mutex<crate::direct::Book>>, Uuid)>,
    media: Arc<Media>,
    id: Uuid,
    token: Uuid,
    room: Arc<CallRoom>,
    send: WebRtcTransport,
    recv: WebRtcTransport,
    native_screen: Option<WebRtcTransport>,
    health_samples: HashMap<ProducerId, std::time::Instant>,
    consumers: HashMap<ProducerId, Consumer>,
}

impl Drop for Participation {
    fn drop(&mut self) {
        let _ = self.room.update(true, |state| {
            state.members.remove(&self.id);
            Ok(())
        });
        if let Some((book, call_id)) = self.direct.take() {
            book.lock()
                .unwrap_or_else(|e| e.into_inner())
                .end(call_id, "Llamada finalizada.");
        }
    }
}

fn transport_info(transport: &WebRtcTransport) -> Value {
    json!({"id": transport.id(), "iceParameters": transport.ice_parameters(),
        "iceCandidates": transport.ice_candidates(), "dtlsParameters": transport.dtls_parameters()})
}

#[derive(Default)]
pub struct Session(Option<Participation>);

fn check_publish_permitted(
    channel: &Channel,
    call: &Participation,
    state: &Roster,
    account: u32,
    source: Source,
) -> Result<()> {
    ensure!(
        channel.permits_media(source.kind() == MediaKind::Audio),
        "Este canal tiene deshabilitado ese tipo de transmisión."
    );
    ensure!(!call.ended.is_cancelled(), "La llamada terminó.");
    ensure!(
        source.kind() != MediaKind::Audio || !state.silenced.contains(&account),
        "Tu audio está silenciado por moderación."
    );
    ensure!(
        state
            .members
            .get(&call.id)
            .is_some_and(|m| !m.tracks.contains_key(&source)),
        "La pista ya existe."
    );
    Ok(())
}

impl Session {
    pub async fn until_ended(&self) {
        if let Some(call) = &self.0 {
            call.ended.cancelled().await
        } else {
            std::future::pending().await
        }
    }
    pub fn clear(&mut self) {
        self.0.take();
    }
    pub fn room_id(&self) -> Option<u32> {
        match self.0.as_ref()?.room.id {
            CallTarget::Room(id) => Some(id),
            CallTarget::Direct(_) => None,
        }
    }
    pub fn enforce_role_permissions(&mut self, room_perms: u64) -> Result<()> {
        let Some(call) = self.0.as_mut() else {
            return Ok(());
        };
        let allow_speak = room_perms & crate::protocol::perms::SPEAK != 0;
        let allow_video = room_perms & crate::protocol::perms::VIDEO_SHARE != 0;
        let mut dropped_screen = false;
        let mut changed = false;
        call.room.update(false, |state| {
            if let Some(member) = state.members.get_mut(&call.id) {
                let before = member.tracks.len();
                member.tracks.retain(|source, _| match source {
                    Source::Microphone => allow_speak,
                    Source::Camera | Source::Screen | Source::ScreenAudio => {
                        if !allow_video && *source == Source::Screen {
                            dropped_screen = true;
                        }
                        allow_video
                    }
                });
                changed = member.tracks.len() != before;
            }
            Ok(())
        })?;
        if dropped_screen {
            call.native_screen.take();
        }
        let _ = changed;
        Ok(())
    }
    async fn join(
        &mut self,
        channel: Arc<Channel>,
        media: &MediaSlot,
        caller: Caller<'_>,
        token: Uuid,
    ) -> Result<Value> {
        ensure!(self.0.is_none(), "Ya estás en una llamada.");
        ensure!(!caller.ended.is_cancelled(), "La llamada terminó.");
        ensure!(
            !channel.archived.load(std::sync::atomic::Ordering::Acquire),
            "Canal archivado."
        );
        if let CallTarget::Room(room_id) = caller.room {
            ensure!(
                channel.voice.load(std::sync::atomic::Ordering::Acquire),
                "Elegí una sala de voz o iniciá una llamada privada."
            );
            let perms = crate::roles::room_permissions(caller.pool, caller.peer.account, room_id)
                .await?;
            ensure!(
                perms & crate::protocol::perms::VIEW_CHANNEL != 0
                    && perms & crate::protocol::perms::CONNECT_VOICE != 0,
                "No tenés permiso para entrar a esta sala de voz."
            );
        }
        let media = Media::get_or_start(media)
            .await
            .context("No se pudo iniciar mediasoup. Revisá la dirección y el puerto de medios.")?;
        let room = media.room(channel, caller.room).await?;
        ensure!(
            !room
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .excluded
                .contains(&caller.peer.account),
            "Fuiste expulsado de esta llamada."
        );
        let profile = crate::store::voice_profile(caller.pool, caller.username).await?;
        let options = || {
            let mut o = WebRtcTransportOptions::new_with_server(media.server.clone());
            o.enable_tcp = true;
            o
        };
        let (send, recv) = tokio::try_join!(
            room.router.create_webrtc_transport(options()),
            room.router.create_webrtc_transport(options())
        )?;
        let id = Uuid::new_v4();
        let sound_mutes = crate::sounds::mutes(caller.pool, caller.peer.account).await?;
        let response = json!({"screenDiagnostics":true,"soundMutes":sound_mutes,"selfId":id, "capabilities":room.router.rtp_capabilities(),
                "send":transport_info(&send),"recv":transport_info(&recv),"iceServers":media.ice_servers});
        room.update(true, |state| {
            ensure!(
                !room
                    .channel
                    .archived
                    .load(std::sync::atomic::Ordering::Acquire),
                "Canal archivado."
            );
            ensure!(!caller.ended.is_cancelled(), "La llamada terminó.");
            ensure!(
                !state.excluded.contains(&caller.peer.account),
                "Fuiste expulsado de esta llamada."
            );
            state.members.insert(
                id,
                Member {
                    username: caller.username.to_owned(),
                    rank: if matches!(room.id, CallTarget::Room(_)) {
                        profile.rank
                    } else {
                        0
                    },
                    display_name: profile.name,
                    avatar: profile.avatar,
                    account: caller.peer.account,
                    ended: caller.ended.clone(),
                    sound_mutes: sound_mutes.into_iter().collect(),
                    tracks: HashMap::new(),
                    screen_health: None,
                    peer: caller.peer.clone(),
                },
            );
            Ok(())
        })?;
        self.0 = Some(Participation {
            id,
            token,
            room,
            media,
            direct: caller.direct,
            send,
            recv,
            native_screen: None,
            health_samples: HashMap::new(),
            ended: caller.ended,
            consumers: HashMap::new(),
        });
        Ok(response)
    }

    pub async fn handle(
        &mut self,
        channel: Arc<Channel>,
        media: &MediaSlot,
        caller: Caller<'_>,
        action: Action,
    ) -> Result<Value> {
        let token = Uuid::parse_str(caller.session)?;
        if matches!(action, Action::Join) {
            if self.0.as_ref().is_some_and(|c| c.ended.is_cancelled()) {
                self.clear();
            }
            return self.join(channel, media, caller, token).await;
        }
        let call = self
            .0
            .as_mut()
            .filter(|c| c.token == token && c.room.id == caller.room && !c.ended.is_cancelled())
            .ok_or_else(|| anyhow!("La sesión de llamada terminó."))?;
        if call.native_screen.is_some() {
            let has_screen = call
                .room
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .members
                .get(&call.id)
                .is_some_and(|m| m.tracks.contains_key(&Source::Screen));
            if !has_screen {
                call.native_screen.take();
            }
        }
        // Native screen video uses its own ICE/DTLS association, but the producer
        // has the same owner, permissions and lifetime as a browser screen track.
        let mut native = None;
        let action = if let Action::PublishNativeScreen {
            dtls_parameters,
            rtp_parameters,
        } = action
        {
            ensure!(call.native_screen.is_none(), "Ya hay una pantalla nativa.");
            if let CallTarget::Room(room_id) = caller.room {
                let perms =
                    crate::roles::room_permissions(caller.pool, caller.peer.account, room_id)
                        .await?;
                ensure!(
                    perms & crate::protocol::perms::VIDEO_SHARE != 0,
                    "No tenés permiso para compartir cámara o pantalla en esta sala."
                );
            }
            {
                let roster = call.room.state.lock().unwrap_or_else(|e| e.into_inner());
                check_publish_permitted(
                    &channel,
                    call,
                    &roster,
                    caller.peer.account,
                    Source::Screen,
                )?;
            }
            let mut options = WebRtcTransportOptions::new_with_server(call.media.server.clone());
            options.enable_tcp = true;
            let transport = call.room.router.create_webrtc_transport(options).await?;
            transport
                .connect(WebRtcTransportRemoteParameters { dtls_parameters })
                .await?;
            native = Some(transport);
            Action::Publish {
                source: Source::Screen,
                rtp_parameters,
            }
        } else {
            action
        };
        match action {
            Action::Join => unreachable!(),
            Action::SoundList { before } => return crate::sounds::list(caller.pool, before).await,
            Action::SoundData { id } => return crate::sounds::data(caller.pool, id).await,
            Action::CreateSound { title, icon, audio } => {
                crate::sounds::create(caller.pool, caller.peer.account, &title, &icon, &audio)
                    .await?;
                let frame = Bytes::from(rmp_serde::to_vec_named(
                    &json!({"type":"sounds_changed","room":caller.room}),
                )?);
                for member in call
                    .room
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .members
                    .values()
                    .filter(|m| !m.ended.is_cancelled())
                {
                    member.peer.deliver(frame.clone());
                }
            }
            Action::MuteSounds { sender, muted } => {
                ensure!(
                    sender != caller.peer.account
                        && (!muted
                            || call
                                .room
                                .state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .members
                                .values()
                                .any(|m| m.account == sender)),
                    "Elegí otro participante de la llamada."
                );
                crate::sounds::mute(caller.pool, caller.peer.account, sender, muted).await?;
                let frame = Bytes::from(rmp_serde::to_vec_named(
                    &json!({"type":"sound_mute","room":caller.room,"sender":sender,"muted":muted}),
                )?);
                for member in call
                    .room
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .members
                    .values_mut()
                    .filter(|m| m.account == caller.peer.account)
                {
                    if muted {
                        member.sound_mutes.insert(sender);
                    } else {
                        member.sound_mutes.remove(&sender);
                    }
                    member.peer.deliver(frame.clone());
                }
            }
            Action::PlaySound { id } => {
                if let CallTarget::Room(room_id) = caller.room {
                    let perms =
                        crate::roles::room_permissions(caller.pool, caller.peer.account, room_id)
                            .await?;
                    ensure!(
                        perms & crate::protocol::perms::PLAY_SOUNDS != 0,
                        "No tenés permiso para reproducir sonidos en esta sala."
                    );
                }
                let (name, icon): (String, String) =
                    sqlx::query_as("SELECT name,icon FROM pc_sounds WHERE id=?")
                        .bind(id)
                        .fetch_optional(caller.pool)
                        .await?
                        .context("Sonido inexistente.")?;
                let roster = call.room.state.lock().unwrap_or_else(|e| e.into_inner());
                ensure!(
                    !call.ended.is_cancelled()
                        && channel.permits_media(true)
                        && !roster.silenced.contains(&caller.peer.account),
                    "Tu audio está deshabilitado en esta llamada."
                );
                let frame = Bytes::from(rmp_serde::to_vec_named(
                    &json!({"type":"call_sound","room":caller.room,"sender":caller.peer.account,"username":caller.username,"id":id,"name":name,"icon":icon}),
                )?);
                for member in roster.members.values().filter(|m| {
                    !m.ended.is_cancelled() && !m.sound_mutes.contains(&caller.peer.account)
                }) {
                    member.peer.deliver(frame.clone());
                }
            }
            Action::Leave => {
                self.0.take();
            }
            Action::Connect {
                sending,
                dtls_parameters,
            } => {
                let transport = if sending { &call.send } else { &call.recv };
                transport
                    .connect(WebRtcTransportRemoteParameters { dtls_parameters })
                    .await?;
            }
            Action::Publish {
                source,
                rtp_parameters,
            } => {
                if let CallTarget::Room(room_id) = caller.room {
                    let perms =
                        crate::roles::room_permissions(caller.pool, caller.peer.account, room_id)
                            .await?;
                    match source {
                        Source::Microphone => ensure!(
                            perms & crate::protocol::perms::SPEAK != 0,
                            "No tenés permiso para hablar en esta sala."
                        ),
                        Source::Camera | Source::Screen | Source::ScreenAudio => ensure!(
                            perms & crate::protocol::perms::VIDEO_SHARE != 0,
                            "No tenés permiso para compartir cámara o pantalla en esta sala."
                        ),
                    }
                }
                check_publish_permitted(
                    &channel,
                    call,
                    &call.room.state.lock().unwrap_or_else(|e| e.into_inner()),
                    caller.peer.account,
                    source,
                )?;
                let producer = native
                    .as_ref()
                    .unwrap_or(&call.send)
                    .produce(ProducerOptions::new(source.kind(), rtp_parameters))
                    .await?;
                let id = producer.id();
                call.room.update(false, |state| {
                    check_publish_permitted(&channel, call, state, caller.peer.account, source)?;
                    state.members.get_mut(&call.id).unwrap().tracks.insert(
                        source,
                        Track(
                            producer,
                            (source == Source::Screen).then(crate::ink::Sheet::default),
                        ),
                    );
                    Ok(())
                })?;
                if source == Source::Screen {
                    eprintln!(
                        "screen_health {}",
                        json!({"event":"published","producerId":id,"native":native.is_some()})
                    );
                }
                if let Some(transport) = native {
                    let response = json!({"id":id, "transport":transport_info(&transport)});
                    call.native_screen = Some(transport);
                    return Ok(response);
                }
                return Ok(json!({"id":id}));
            }
            Action::Stop { source } => {
                call.room.update(false, |state| {
                    if let Some(member) = state.members.get_mut(&call.id) {
                        member.tracks.remove(&source);
                    }
                    Ok(())
                })?;
                if matches!(source, Source::Screen) {
                    call.native_screen.take();
                }
            }
            Action::PublishNativeScreen { .. } => unreachable!(),
            Action::Annotate { producer_id, .. }
            | Action::AnnotationControl { producer_id, .. }
            | Action::AnnotationState { producer_id } => {
                let mut roster = call.room.state.lock().unwrap_or_else(|e| e.into_inner());
                let (owner, sheet) = roster
                    .members
                    .iter_mut()
                    .find_map(|(member_id, m)| {
                        let track = m.tracks.get_mut(&Source::Screen)?;
                        if track.0.id() != producer_id {
                            return None;
                        }
                        Some((*member_id, track.1.as_mut()?))
                    })
                    .context("La pantalla ya no se comparte.")?;
                let data = match action {
                    Action::Annotate {
                        points,
                        tool,
                        color,
                        width,
                        ..
                    } => sheet.draw(call.id, tool, color, width, points)?,
                    Action::AnnotationControl { operation, .. } => {
                        let Some(val) = sheet.control(call.id, owner == call.id, &operation)?
                        else {
                            return Ok(Value::Null);
                        };
                        val
                    }
                    _ => return Ok(sheet.snapshot()),
                };
                let frame = Bytes::from(rmp_serde::to_vec_named(
                    &json!({"type":"annotation","room":call.room.id,"producer":producer_id,"data":data}),
                )?);
                for member in roster.members.values().filter(|m| !m.ended.is_cancelled()) {
                    member.peer.deliver(frame.clone());
                }
            }
            Action::Moderate {
                participant,
                operation,
                destination,
            } => {
                call.room
                    .moderate(
                        caller.pool,
                        caller.subscription,
                        caller.peer.account,
                        call.room.participant_account(participant)?,
                        operation,
                        destination,
                    )
                    .await?;
            }
            Action::Consume {
                producer_id,
                rtp_capabilities,
            } => {
                ensure!(
                    call.room.has_remote_track(call.id, producer_id),
                    "La pista no está disponible en esta llamada."
                );
                call.consumers.retain(|_, c| !c.closed());
                ensure!(
                    call.room
                        .router
                        .can_consume(&producer_id, &rtp_capabilities),
                    "Códec incompatible con este dispositivo."
                );
                call.consumers.remove(&producer_id);
                let mut opts = ConsumerOptions::new(producer_id, rtp_capabilities);
                opts.paused = true;
                let consumer = call.recv.consume(opts).await?;
                let response = json!({
                    "id": consumer.id(),
                    "producerId": producer_id,
                    "kind": consumer.kind(),
                    "rtpParameters": consumer.rtp_parameters()
                });
                call.consumers.insert(producer_id, consumer);
                return Ok(response);
            }
            Action::ScreenHealth {
                producer_id,
                consumer_id,
                event,
                counters,
            } => {
                let port = call.media.port;
                return screen_health::sample(
                    call,
                    port,
                    producer_id,
                    consumer_id,
                    event,
                    counters,
                )
                .await;
            }
            Action::Resume { consumer_id } => {
                let c = call
                    .consumers
                    .values()
                    .find(|c| c.id() == consumer_id)
                    .context("Pista cerrada.")?;
                c.resume().await?;
            }
            Action::Unconsume { producer_id } => {
                call.consumers.remove(&producer_id);
            }
        }
        Ok(Value::Null)
    }
}
