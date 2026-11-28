mod admin;
mod assets;
mod calls;
mod direct;
mod files;
mod friends;
mod hub;
mod ink;
mod previews;
use privatechat_protocol as protocol;
mod roles;
mod sessions;
mod sounds;
mod store;

use anyhow::{Context, Result, anyhow, bail};
use axum::{
    Router,
    extract::{
        ConnectInfo, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use bytes::Bytes;
use hub::{Directory, Peer, Subscription};
use protocol::{Command, Event};
use sqlx::mysql::MySqlPoolOptions;
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{Semaphore, mpsc, oneshot},
    time::timeout,
};
use tokio_util::sync::CancellationToken;

const MAX_GLOBAL_WS_CONNECTIONS: usize = 2048;
const MAX_PER_IP_WS_CONNECTIONS: usize = 32;

struct Server {
    membership: tokio::sync::RwLock<()>,
    preview_slots: Arc<Semaphore>,
    search_slots: Arc<Semaphore>,
    direct: Arc<std::sync::Mutex<direct::Book>>,
    media: calls::MediaSlot,
    pool: sqlx::MySqlPool,
    channels: Directory,
    password_jobs: Semaphore,
    register_jobs: Semaphore,
    failed_logins: Throttle,
    ip_auth: IpAuthLimiter,
    connections: Arc<Connections>,
    trust_proxy: bool,
    sessions: sessions::LiveSessions,
    shutdown: CancellationToken,
}

#[derive(Default)]
struct ConnectionCounts {
    total: usize,
    by_ip: HashMap<IpAddr, usize>,
}

#[derive(Default)]
struct Connections(std::sync::Mutex<ConnectionCounts>);

struct ConnectionGuard {
    connections: Arc<Connections>,
    ip: IpAddr,
}

impl Connections {
    fn acquire(self: &Arc<Self>, ip: IpAddr) -> Option<ConnectionGuard> {
        let mut counts = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let per_ip = counts.by_ip.get(&ip).copied().unwrap_or(0);
        if counts.total >= MAX_GLOBAL_WS_CONNECTIONS || per_ip >= MAX_PER_IP_WS_CONNECTIONS {
            return None;
        }
        counts.total += 1;
        *counts.by_ip.entry(ip).or_insert(0) += 1;
        Some(ConnectionGuard {
            connections: self.clone(),
            ip,
        })
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        let mut counts = self.connections.0.lock().unwrap_or_else(|e| e.into_inner());
        counts.total = counts.total.saturating_sub(1);
        if let Some(n) = counts.by_ip.get_mut(&self.ip) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                counts.by_ip.remove(&self.ip);
            }
        }
    }
}

/// Failed sign-ins per account and address. From the fifth failure each new attempt waits longer.
#[derive(Default)]
struct Throttle(std::sync::Mutex<HashMap<(String, IpAddr), (u32, tokio::time::Instant)>>);

impl Throttle {
    const MEMORY: Duration = Duration::from_secs(15 * 60);
    const SOFT_CAP: usize = 4096;
    const EVICT_TARGET: usize = 3072;

    fn blocked(&self, key: &(String, IpAddr)) -> bool {
        let now = tokio::time::Instant::now();
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .is_some_and(|(_, until)| *until > now)
    }
    fn failed(&self, key: (String, IpAddr)) {
        let now = tokio::time::Instant::now();
        let mut attempts = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if attempts.len() >= Self::SOFT_CAP {
            attempts.retain(|_, (_, until)| *until + Self::MEMORY > now);
            if attempts.len() >= Self::SOFT_CAP {
                let mut oldest: Vec<_> = attempts
                    .iter()
                    .map(|(k, (_, until))| (k.clone(), *until))
                    .collect();
                oldest.sort_unstable_by_key(|(_, until)| *until);
                let remove_count = attempts.len().saturating_sub(Self::EVICT_TARGET);
                for (k, _) in oldest.into_iter().take(remove_count) {
                    attempts.remove(&k);
                }
            }
        }
        let (failures, until) = attempts.entry(key).or_insert((0, now));
        if *until + Self::MEMORY < now {
            *failures = 0;
        }
        *failures += 1;
        let wait = if *failures < 5 {
            0
        } else {
            (1u64 << (*failures - 4).min(6)).min(60)
        };
        *until = now + Duration::from_secs(wait);
    }
    fn cleared(&self, key: &(String, IpAddr)) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
    }
}

struct IpAuthState {
    failures: u32,
    blocked_until: tokio::time::Instant,
    last_seen: tokio::time::Instant,
    register_bucket: Bucket,
    resume_bucket: Bucket,
}

impl IpAuthState {
    fn new(now: tokio::time::Instant) -> Self {
        Self {
            failures: 0,
            blocked_until: now,
            last_seen: now,
            register_bucket: Bucket::new(10.0, 0.1),
            resume_bucket: Bucket::new(30.0, 2.0),
        }
    }
}

/// Per-IP rate limiting across Login, Register, and ResumeSession with bounded eviction.
#[derive(Default)]
struct IpAuthLimiter(std::sync::Mutex<HashMap<IpAddr, IpAuthState>>);

impl IpAuthLimiter {
    const MEMORY: Duration = Duration::from_secs(15 * 60);
    const SOFT_CAP: usize = 4096;
    const EVICT_TARGET: usize = 3072;

    fn prune(entries: &mut HashMap<IpAddr, IpAuthState>, now: tokio::time::Instant) {
        if entries.len() < Self::SOFT_CAP {
            return;
        }
        entries.retain(|_, s| s.last_seen + Self::MEMORY > now || s.blocked_until > now);
        if entries.len() >= Self::SOFT_CAP {
            let mut oldest: Vec<_> = entries.iter().map(|(ip, s)| (*ip, s.last_seen)).collect();
            oldest.sort_unstable_by_key(|(_, seen)| *seen);
            let remove_count = entries.len().saturating_sub(Self::EVICT_TARGET);
            for (ip, _) in oldest.into_iter().take(remove_count) {
                entries.remove(&ip);
            }
        }
    }

    fn blocked(&self, ip: IpAddr) -> bool {
        let now = tokio::time::Instant::now();
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&ip)
            .is_some_and(|s| s.blocked_until > now)
    }

    fn failed(&self, ip: IpAddr) {
        let now = tokio::time::Instant::now();
        let mut entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune(&mut entries, now);
        let state = entries.entry(ip).or_insert_with(|| IpAuthState::new(now));
        if state.blocked_until + Self::MEMORY < now {
            state.failures = 0;
        }
        state.last_seen = now;
        state.failures += 1;
        if state.failures >= 20 {
            let wait = (1u64 << (state.failures - 19).min(6)).min(60);
            state.blocked_until = now + Duration::from_secs(wait);
        }
    }

    fn allow_register(&self, ip: IpAddr) -> bool {
        let now = tokio::time::Instant::now();
        let mut entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune(&mut entries, now);
        let state = entries.entry(ip).or_insert_with(|| IpAuthState::new(now));
        state.last_seen = now;
        state.blocked_until <= now && state.register_bucket.take()
    }

    fn allow_resume(&self, ip: IpAddr) -> bool {
        let now = tokio::time::Instant::now();
        let mut entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune(&mut entries, now);
        let state = entries.entry(ip).or_insert_with(|| IpAuthState::new(now));
        state.last_seen = now;
        state.blocked_until <= now && state.resume_bucket.take()
    }
}

/// Token bucket for commands whose result is broadcast to other people or uses server resources.
struct Bucket {
    tokens: f64,
    burst: f64,
    per_second: f64,
    at: tokio::time::Instant,
}

impl Bucket {
    fn new(burst: f64, per_second: f64) -> Self {
        Self {
            tokens: burst,
            burst,
            per_second,
            at: tokio::time::Instant::now(),
        }
    }
    fn take(&mut self) -> bool {
        let now = tokio::time::Instant::now();
        self.tokens = (self.tokens + now.duration_since(self.at).as_secs_f64() * self.per_second)
            .min(self.burst);
        self.at = now;
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }
}

fn client_ip(remote: IpAddr, headers: &HeaderMap, trust_proxy: bool) -> IpAddr {
    if !trust_proxy {
        return remote;
    }
    // Prefer X-Real-IP (overwritten by nginx/caddy); fall back to the rightmost X-Forwarded-For entry
    // appended by the trusted proxy rather than client-spoofable leftmost entries.
    if let Some(ip) = headers
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<IpAddr>().ok())
    {
        return ip;
    }
    if let Some(ip) = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.rsplit(',').find_map(|part| part.trim().parse::<IpAddr>().ok()))
    {
        return ip;
    }
    remote
}

async fn wait_for_shutdown() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    if std::env::args().nth(1).as_deref() == Some("--check-media") {
        calls::Media::check().await?;
        println!("mediasoup OK");
        return Ok(());
    }
    let url = std::env::var("PRIVATECHAT_DATABASE_URL")
        .context("Set PRIVATECHAT_DATABASE_URL to a dedicated MariaDB database")?;
    let pool = MySqlPoolOptions::new()
        .max_connections(16)
        .connect(&url)
        .await?;
    {
        // MariaDB requires a nonnegative GET_LOCK timeout. Serialize DDL on the same connection.
        let mut db = pool.acquire().await?;
        let acquired: Option<i64> = sqlx::query_scalar(
            "SELECT CAST(GET_LOCK(SHA2(CONCAT(DATABASE(),'/privatechat/migrate'),256),60) AS SIGNED)",
        )
        .fetch_one(&mut *db)
        .await?;
        anyhow::ensure!(
            acquired == Some(1),
            "No se pudo reservar la base para las migraciones."
        );
        // Migration 0002 seeded the oldest account and is already checksummed on
        // deployed databases. Require a local operator to confirm that one-time upgrade.
        let before_owner_migration: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM information_schema.tables WHERE table_schema=DATABASE() AND table_name='pc_accounts')
             AND NOT EXISTS(SELECT 1 FROM information_schema.tables WHERE table_schema=DATABASE() AND table_name='pc_owner')",
        ).fetch_one(&mut *db).await?;
        if before_owner_migration {
            let oldest: Option<String> = sqlx::query_scalar("SELECT username FROM pc_accounts ORDER BY id LIMIT 1")
                .fetch_optional(&mut *db).await?;
            if let Some(username) = oldest {
                anyhow::ensure!(
                    std::env::var("PRIVATECHAT_CONFIRM_LEGACY_OWNER").as_deref() == Ok(username.as_str()),
                    "Base anterior al sistema de roles. Verificá el usuario más antiguo y confirmalo con PRIVATECHAT_CONFIRM_LEGACY_OWNER antes de migrar."
                );
            }
        }
        let mut migrator = sqlx::migrate!();
        migrator.set_locking(false).run(&mut *db).await?;
        sqlx::query("SELECT RELEASE_LOCK(SHA2(CONCAT(DATABASE(),'/privatechat/migrate'),256))")
            .execute(&mut *db)
            .await?;
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => {}
        [flag, name] if flag == "--init-owner" => {
            use std::io::IsTerminal;
            anyhow::ensure!(
                !std::io::stdin().is_terminal(),
                "Pasá la contraseña por entrada estándar desde un archivo privado."
            );
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            store::initialize_owner(&pool, name, line.trim_end_matches(['\r', '\n']).to_owned())
                .await?;
            println!("Propietario creado.");
            return Ok(());
        }
        _ => anyhow::bail!("Uso: privatechat-server [--init-owner USUARIO | --check-media]"),
    }
    sqlx::query("DELETE FROM pc_file_parts WHERE message_id IS NULL AND created_at < CURRENT_TIMESTAMP - INTERVAL 1 HOUR")
        .execute(&pool)
        .await?;
    sqlx::query("DELETE FROM pc_sessions WHERE expires_at <= UTC_TIMESTAMP(6)")
        .execute(&pool)
        .await?;
    let trust_proxy = std::env::var("PRIVATECHAT_TRUST_PROXY")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let shutdown = CancellationToken::new();
    let state = Arc::new(Server {
        membership: Default::default(),
        preview_slots: Arc::new(Semaphore::new(8)),
        search_slots: Arc::new(Semaphore::new(8)),
        direct: Default::default(),
        media: Default::default(),
        pool: pool.clone(),
        channels: Directory::default(),
        password_jobs: Semaphore::new(4),
        register_jobs: Semaphore::new(4),
        failed_logins: Throttle::default(),
        ip_auth: IpAuthLimiter::default(),
        connections: Arc::new(Connections::default()),
        trust_proxy,
        sessions: Default::default(),
        shutdown: shutdown.clone(),
    });
    let cleanup_cancel = shutdown.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(3600));
        tick.tick().await;
        loop {
            tokio::select! {
                _ = cleanup_cancel.cancelled() => break,
                _ = tick.tick() => {
                    let _ = sqlx::query(
                        "DELETE FROM pc_file_parts WHERE message_id IS NULL AND created_at < CURRENT_TIMESTAMP - INTERVAL 1 HOUR",
                    )
                    .execute(&pool)
                    .await;
                    let _ = sqlx::query("DELETE FROM pc_sessions WHERE expires_at <= UTC_TIMESTAMP(6)")
                        .execute(&pool)
                        .await;
                }
            }
        }
    });
    let app = Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/v1/chat", get(upgrade))
        .route("/app/", get(|| mobile_asset("index.html".into())))
        .route(
            "/app/{name}",
            get(|axum::extract::Path(name): axum::extract::Path<String>| mobile_asset(name)),
        )
        .with_state(state);
    let address = std::env::var("PRIVATECHAT_BIND").unwrap_or_else(|_| "127.0.0.1:7810".into());
    let listener = tokio::net::TcpListener::bind(address).await?;
    println!("PrivateChat listening on {}", listener.local_addr()?);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        wait_for_shutdown().await;
        shutdown.cancel();
    })
    .await?;
    Ok(())
}

async fn mobile_asset(name: String) -> Response {
    let mime = match name.as_str() {
        "rnnoise.wasm" => "application/wasm",
        "voice-worklet.js" | "rnnoise-processor.js" => "text/javascript; charset=utf-8",
        "index.html" => "text/html; charset=utf-8",
        "style.css" => "text/css; charset=utf-8",
        "history.js" | "composer.js" | "assets.js" | "app.js" | "calls.js" | "mobile.js"
        | "chat-tools.js" | "profiles.js" | "roles.js" => "text/javascript; charset=utf-8",
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let Some(root) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.join("mobile")))
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match tokio::fs::read(root.join(name)).await {
        Ok(bytes) => (
            [
                ("content-type", mime),
                ("x-content-type-options", "nosniff"),
                ("cache-control", "no-store"),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn upgrade(
    State(server): State<Arc<Server>>,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let ip = client_ip(address.ip(), &headers, server.trust_proxy);
    let Some(guard) = server.connections.acquire(ip) else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    ws.max_message_size(264 * 1024)
        .max_frame_size(264 * 1024)
        .on_upgrade(move |socket| async move {
            let _guard = guard;
            if let Err(err) = serve(socket, server, ip).await {
                eprintln!("Connection ended: {err}");
            }
        })
}

fn encode(event: &Event<'_>) -> Result<Bytes> {
    Ok(rmp_serde::to_vec_named(event)?.into())
}

fn decode_command(data: &[u8]) -> Result<Command, rmp_serde::decode::Error> {
    let mut de = rmp_serde::Deserializer::from_read_ref(data);
    de.set_max_depth(32);
    serde::Deserialize::deserialize(&mut de)
}

fn client_error(err: &anyhow::Error) -> String {
    if let Some(db) = err.downcast_ref::<sqlx::Error>() {
        if db
            .as_database_error()
            .is_some_and(|e| e.is_unique_violation())
        {
            return "Ese nombre ya está en uso.".into();
        }
        eprintln!("Database operation failed: {db}");
        return "No se pudo completar la operación.".into();
    }
    err.to_string()
}

fn error_target(cmd: &Command) -> (Option<u32>, Option<String>) {
    match cmd {
        Command::Send {
            room, request_id, ..
        } => (Some(*room), Some(request_id.clone())),
        Command::Upload { room, transfer, .. }
        | Command::Attach {
            room,
            request_id: transfer,
            ..
        } => (Some(*room), Some(transfer.clone())),
        Command::CheckUpdate { .. } => (None, Some("check-update".into())),
        Command::CreateAsset { request_id, .. }
        | Command::AssetData { request_id, .. }
        | Command::DeleteAsset { request_id, .. } => (None, Some(request_id.clone())),
        Command::History { room, .. } | Command::Read { room, .. } => (Some(*room), None),
        Command::Download {
            room,
            message,
            position,
            ..
        } => (Some(*room), Some(format!("file:{message}:{position}"))),
        _ => (None, None),
    }
}

async fn next_command(socket: &mut WebSocket) -> Result<Option<Command>> {
    loop {
        match socket.recv().await.transpose()? {
            Some(Message::Binary(data)) => return Ok(Some(decode_command(&data)?)),
            Some(Message::Close(_)) | None => return Ok(None),
            Some(Message::Ping(_) | Message::Pong(_)) => continue,
            _ => bail!("Expected binary MessagePack"),
        }
    }
}

async fn write(socket: &mut WebSocket, data: Bytes) -> Result<()> {
    timeout(Duration::from_secs(10), socket.send(Message::Binary(data))).await??;
    Ok(())
}

async fn serve(mut socket: WebSocket, server: Arc<Server>, address: IpAddr) -> Result<()> {
    let first = timeout(Duration::from_secs(15), next_command(&mut socket)).await??;
    let token;
    let live;
    let (account, canonical) = if let Some(Command::ResumeSession {
        username,
        token: saved,
    }) = first
    {
        if !server.ip_auth.allow_resume(address) {
            write(
                &mut socket,
                encode(&Event::Error {
                    detail: &store::AuthError::Throttled.to_string(),
                    room: None,
                    request_id: None,
                    retry: true,
                })?,
            )
            .await?;
            return Ok(());
        }
        if !sessions::valid_token(&saved) {
            server.ip_auth.failed(address);
            write(&mut socket, encode(&Event::SessionExpired)?).await?;
            return Ok(());
        }
        token = saved;
        live = server.sessions.watch(&token);
        let Some((account, name)) = sessions::resume(&server.pool, &username, &token).await? else {
            server.ip_auth.failed(address);
            write(&mut socket, encode(&Event::SessionExpired)?).await?;
            return Ok(());
        };
        (account, name)
    } else {
        let (username, password, register) = match first {
            Some(Command::Login { username, password }) => (username, password, false),
            Some(Command::Register { username, password }) => (username, password, true),
            _ => bail!("Authentication required"),
        };
        let attempt = (
            username
                .chars()
                .take(32)
                .collect::<String>()
                .to_ascii_lowercase(),
            address,
        );
        let outcome = if server.ip_auth.blocked(address)
            || (register && !server.ip_auth.allow_register(address))
            || (!register && server.failed_logins.blocked(&attempt))
        {
            Err(store::AuthError::Throttled.into())
        } else {
            let slots = if register {
                &server.register_jobs
            } else {
                &server.password_jobs
            };
            store::authenticate(&server.pool, slots, &username, password, register).await
        };
        let (account, canonical) = match outcome {
            Ok(identity) => {
                server.failed_logins.cleared(&attempt);
                identity
            }
            Err(err) => {
                let cause = err.downcast_ref::<store::AuthError>();
                if matches!(cause, Some(store::AuthError::Denied)) {
                    server.failed_logins.failed(attempt);
                    server.ip_auth.failed(address);
                }
                // Busy slots, throttling and database trouble pass. Clients keep their session and retry.
                let retry = matches!(
                    cause,
                    Some(store::AuthError::Busy | store::AuthError::Throttled)
                ) || err.downcast_ref::<sqlx::Error>().is_some();
                write(
                    &mut socket,
                    encode(&Event::Error {
                        detail: &client_error(&err),
                        room: None,
                        request_id: None,
                        retry,
                    })?,
                )
                .await?;
                return Ok(());
            }
        };
        token = sessions::issue(&server.pool, account).await?;
        live = server.sessions.watch(&token);
        (account, canonical)
    };
    let (new_rooms, mut room_updates) = mpsc::channel(64);
    let (perm_sync, mut perm_updates) = mpsc::channel(4);
    let (tx, mut rx) = mpsc::channel(128);
    let peer = Peer {
        account,
        tx,
        new_rooms,
        perm_sync,
        closed: CancellationToken::new(),
    };
    let membership = server.membership.read().await;
    let line = direct::Line::open(&server.direct, &canonical, peer.clone());
    let account_perms = roles::account_context(&server.pool, account).await?;
    let perm_map = roles::all_room_permissions(&server.pool, &account_perms).await?;
    let mut rooms_meta: Vec<(u32, bool, bool, bool, bool)> = sqlx::query_as(
        "SELECT r.id, r.voice_channel, (dm.room_id IS NOT NULL), r.audio_enabled, r.video_enabled
         FROM pc_members s
         JOIN pc_rooms r ON r.id=s.room_id
         LEFT JOIN pc_private_rooms dm ON dm.room_id=r.id
         WHERE s.account_id=? AND NOT r.archived",
    )
    .bind(account)
    .fetch_all(&server.pool)
    .await?;
    rooms_meta.retain(|(id, _, private_chat, _, _)| {
        *private_chat
            || perm_map
                .get(id)
                .is_some_and(|p| *p & protocol::perms::VIEW_CHANNEL != 0)
    });
    let mut subscription = Subscription::open_initialized(&server.channels, rooms_meta, &peer);
    // Subscribe before reading watermarks so nothing falls between snapshot and live stream.
    let mut rooms = store::rooms(&server.pool, account).await?;
    // Line was registered before we read ids. A room created between the two
    // queries is already queued on room_updates. add_room takes its own snapshot
    // under the room's ordering lock before delivering it to this session.
    rooms.retain(|room| {
        let Some(channel) = subscription.rooms.get(&room.id) else {
            return false;
        };
        channel.media_settings(room.audio_enabled, room.video_enabled);
        channel
            .private_chat
            .store(room.private_chat, Ordering::Release);
        channel.voice.store(room.voice_channel, Ordering::Release);
        true
    });
    let profile = store::voice_profile(&server.pool, &canonical).await?;
    drop(membership);
    write(
        &mut socket,
        encode(&Event::Ready {
            token: &token,
            rank: profile.rank,
            permissions: account_perms.permissions,
            profile: (profile.name, profile.avatar),
            active_calls: subscription
                .rooms
                .iter()
                .filter_map(|(id, channel)| {
                    let count = channel.callers.load(Ordering::Relaxed);
                    (count > 0).then_some((*id, count))
                })
                .collect(),
            account,
            username: &canonical,
            rooms: &rooms,
            ping: true,
        })?,
    )
    .await?;

    for room in rooms.iter().filter(|r| r.voice_channel) {
        if let Some(ch) = subscription.access(&room.id) {
            let frame = ch
                .presence
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .1
                .clone();
            if let Some(frame) = frame {
                write(&mut socket, frame).await?;
            }
        }
    }

    // Decouple WebSocket frame I/O (draining `rx` + heartbeats) from command execution
    // so slow DB/media commands never stall outgoing frames or trigger backpressure disconnects.
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<Command>(32);
    let (final_tx, mut final_rx) = oneshot::channel::<Bytes>();
    let io_done = CancellationToken::new();
    let self_logout = AtomicBool::new(false);

    let io_loop = async {
        let mut unreadable = 0usize;
        let mut pending_cmd: Option<Command> = None;
        let mut heartbeat = tokio::time::interval(Duration::from_secs(25));
        heartbeat.tick().await;
        let mut last_seen = tokio::time::Instant::now();
        let outcome: Result<()> = loop {
            tokio::select! {
                biased;
                _ = server.shutdown.cancelled() => break Ok(()),
                Ok(frame) = &mut final_rx => {
                    if let Err(e) = write(&mut socket, frame).await {
                        break Err(e);
                    }
                    break Ok(());
                }
                _ = live.closed.cancelled(), if !self_logout.load(Ordering::Acquire) => {
                    if !self_logout.load(Ordering::Acquire) {
                        if let Err(e) = write(&mut socket, encode(&Event::SessionExpired)?).await {
                            break Err(e);
                        }
                        break Ok(());
                    }
                }
                _ = peer.closed.cancelled() => break Ok(()),
                Some(data) = rx.recv() => {
                    if let Err(e) = write(&mut socket, data).await {
                        break Err(e);
                    }
                }
                _ = heartbeat.tick() => {
                    if last_seen.elapsed() > Duration::from_secs(75) {
                        break Ok(());
                    }
                    match timeout(Duration::from_secs(10), socket.send(Message::Ping(Bytes::new()))).await {
                        Ok(Ok(())) => {}
                        Ok(Err(e)) => break Err(e.into()),
                        Err(e) => break Err(e.into()),
                    }
                }
                permit = cmd_tx.reserve(), if pending_cmd.is_some() => {
                    match permit {
                        Ok(p) => p.send(pending_cmd.take().unwrap()),
                        Err(_) => break Ok(()),
                    }
                }
                frame = socket.recv(), if pending_cmd.is_none() => {
                    last_seen = tokio::time::Instant::now();
                    let cmd: Command = match frame.transpose() {
                        Ok(Some(Message::Binary(data))) => match decode_command(&data) {
                            Ok(cmd) => cmd,
                            Err(_) => {
                                // A newer client may send commands this server does not know.
                                unreadable += 1;
                                if unreadable > 20 {
                                    break Err(anyhow!("Too many unreadable commands"));
                                }
                                peer.deliver(encode(&Event::Error {
                                    detail: "El servidor no reconoce esa acción. Actualizá la aplicación o el servidor.",
                                    room: None,
                                    request_id: None,
                                    retry: false,
                                })?);
                                continue;
                            }
                        },
                        Ok(Some(Message::Ping(_) | Message::Pong(_))) => continue,
                        Ok(Some(Message::Close(_)) | None) => break Ok(()),
                        Ok(_) => break Err(anyhow!("Expected binary MessagePack")),
                        Err(e) => break Err(e.into()),
                    };
                    match cmd_tx.try_send(cmd) {
                        Ok(()) => {}
                        Err(mpsc::error::TrySendError::Full(cmd)) => pending_cmd = Some(cmd),
                        Err(mpsc::error::TrySendError::Closed(_)) => break Ok(()),
                    }
                }
            }
        };
        drop(cmd_tx);
        io_done.cancel();
        outcome
    };

    let worker_loop = async {
        let mut final_tx = Some(final_tx);
        let mut call = calls::Session::default();
        let mut upload = files::Upload::default();
        let mut typing_at = None;
        let mut posts = Bucket::new(20.0, 5.0);
        let mut strokes = Bucket::new(60.0, 30.0);
        let mut sheet_updates = Bucket::new(20.0, 5.0);
        let mut sound_plays = Bucket::new(2.0, 0.5);
        let mut uploads = Bucket::new(300.0, 50.0);
        let mut downloads = Bucket::new(300.0, 50.0);
        let mut asset_creates = Bucket::new(6.0, 0.25);
        let mut asset_reads = Bucket::new(40.0, 15.0);
        let mut searches = Bucket::new(10.0, 1.0);
        let mut previews = Bucket::new(10.0, 1.0);
        let mut dials = Bucket::new(5.0, 0.2);
        let mut profiles = Bucket::new(5.0, 0.5);
        let mut members_queries = Bucket::new(10.0, 1.0);
        let mut recheck = tokio::time::interval(Duration::from_secs(600));
        recheck.tick().await;
        let mut prune_tick = tokio::time::interval(Duration::from_secs(60));
        prune_tick.tick().await;

        let outcome: Result<()> = loop {
            tokio::select! {
                _ = io_done.cancelled() => break Ok(()),
                _ = server.shutdown.cancelled() => break Ok(()),
                _ = call.until_ended() => call.clear(),
                _ = prune_tick.tick() => subscription.prune(),
                _ = recheck.tick() => {
                    if sessions::resume(&server.pool, &canonical, &token).await?.is_none() {
                        if let Some(tx) = final_tx.take() {
                            let _ = tx.send(encode(&Event::SessionExpired)?);
                        }
                        break Ok(());
                    }
                }
                Some(id) = room_updates.recv() => {
                    if subscription.access(&id).is_none() {
                        add_room(&server, &mut subscription, &peer, id, false).await?;
                    }
                }
                Some(()) = perm_updates.recv() => {
                    sync_peer_permissions(&server, &mut subscription, &peer, &mut call).await?;
                }
                cmd = cmd_rx.recv() => {
                    let Some(cmd) = cmd else { break Ok(()); };
                    if matches!(cmd, Command::Logout) {
                        sessions::revoke(&server.pool, &token).await?;
                        self_logout.store(true, Ordering::Release);
                        live.closed.cancel();
                        if let Some(tx) = final_tx.take() {
                            let _ = tx.send(encode(&Event::LoggedOut)?);
                        }
                        break Ok(());
                    }
                    if matches!(cmd, Command::Typing { .. }) {
                        let now = tokio::time::Instant::now();
                        if typing_at.is_some_and(|at| now.duration_since(at) < Duration::from_secs(1)) {
                            continue;
                        }
                        typing_at = Some(now);
                    }
                    let allowed = match &cmd {
                        Command::Send { .. }
                        | Command::Attach { .. }
                        | Command::Edit { .. }
                        | Command::Delete { .. }
                        | Command::React { .. } => posts.take(),
                        Command::Upload { .. } => uploads.take(),
                        Command::Download { .. } => downloads.take(),
                        Command::CreateAsset { .. } => asset_creates.take(),
                        Command::AssetData { .. } => asset_reads.take(),
                        Command::Search { .. } => searches.take(),
                        Command::Preview { .. } => previews.take(),
                        Command::Dial { .. } => dials.take(),
                        Command::Profile { .. } => profiles.take(),
                        Command::Members { .. } => members_queries.take(),
                        Command::Call { action, .. }
                            if action.get("name").and_then(|n| n.as_str()) == Some("play_sound") =>
                        {
                            sound_plays.take()
                        }
                        Command::Call { action, .. }
                            if action.get("name").and_then(|name| name.as_str())
                                == Some("annotate") =>
                        {
                            strokes.take()
                        }
                        Command::Call { action, .. }
                            if matches!(
                                action.get("name").and_then(|n| n.as_str()),
                                Some("annotation_control" | "annotation_state")
                            ) =>
                        {
                            sheet_updates.take()
                        }
                        _ => true,
                    };
                    if !allowed {
                        let detail = "Estás enviando demasiado rápido. Esperá un momento.";
                        peer.deliver(match &cmd {
                            Command::Call {
                                session, request, ..
                            } => encode(&Event::CallResult {
                                session,
                                request: *request,
                                data: serde_json::Value::Null,
                                error: Some(detail.into()),
                            })?,
                            _ => {
                                let (room, request_id) = error_target(&cmd);
                                encode(&Event::Error {
                                    detail,
                                    room,
                                    request_id: request_id.as_deref(),
                                    retry: false,
                                })?
                            }
                        });
                        continue;
                    }
                    handle_command(
                        cmd,
                        &server,
                        &mut subscription,
                        &peer,
                        &canonical,
                        &line,
                        &mut call,
                        &mut upload,
                    )
                    .await?;
                }
            }
        };
        if final_tx.is_some() {
            // Worker stopped without sending a final frame (e.g. fatal error); wake io_loop.
            peer.closed.cancel();
        }
        outcome
    };

    let (io_res, worker_res) = tokio::join!(io_loop, worker_loop);
    worker_res?;
    io_res
}

async fn sync_peer_permissions(
    server: &Server,
    subscription: &mut Subscription,
    peer: &Peer,
    call: &mut calls::Session,
) -> Result<()> {
    let ctx = roles::account_context(&server.pool, peer.account).await?;
    let perm_map = roles::all_room_permissions(&server.pool, &ctx).await?;
    let visible_rooms = store::rooms(&server.pool, peer.account).await?;
    let visible_ids: std::collections::HashSet<u32> = visible_rooms.iter().map(|r| r.id).collect();

    let current_ids: Vec<u32> = subscription.rooms.keys().copied().collect();
    for id in current_ids {
        let is_dm = subscription
            .rooms
            .get(&id)
            .is_some_and(|ch| ch.private_chat.load(Ordering::Acquire));
        if !is_dm && !visible_ids.contains(&id) {
            if let Some(ch) = subscription.remove_channel(id)
                && call.room_id() == Some(id)
            {
                call.clear();
                if let Some(active) = ch.call.lock().await.upgrade() {
                    active.close(Some(peer.account));
                }
            }
            peer.deliver(
                rmp_serde::to_vec_named(&serde_json::json!({"type":"room_removed","room":id}))?
                    .into(),
            );
        }
    }

    if let Some(active_room) = call.room_id() {
        let mask = perm_map.get(&active_room).copied().unwrap_or(0);
        let can_stay = mask & (protocol::perms::VIEW_CHANNEL | protocol::perms::CONNECT_VOICE)
            == (protocol::perms::VIEW_CHANNEL | protocol::perms::CONNECT_VOICE);
        if !can_stay {
            call.clear();
        } else {
            let _ = call.enforce_role_permissions(mask);
        }
    }

    for room in &visible_rooms {
        if subscription.access(&room.id).is_none() {
            add_room(server, subscription, peer, room.id, false).await?;
        }
    }

    let mut room_perms = serde_json::Map::new();
    for room in &visible_rooms {
        room_perms.insert(room.id.to_string(), serde_json::json!(room.permissions));
    }
    peer.deliver(
        rmp_serde::to_vec_named(&serde_json::json!({
            "type": "permissions_updated",
            "rank": ctx.effective_rank(),
            "permissions": ctx.permissions,
            "rooms": room_perms,
        }))?
        .into(),
    );
    Ok(())
}

async fn add_room(
    server: &Server,
    subscription: &mut Subscription,
    peer: &Peer,
    id: u32,
    select: bool,
) -> Result<()> {
    let _membership = server.membership.read().await;
    let Some((voice, private_chat, audio, video, archived)): Option<(bool, bool, bool, bool, bool)> =
        sqlx::query_as(
            "SELECT r.voice_channel, (dm.room_id IS NOT NULL), r.audio_enabled, r.video_enabled, r.archived
             FROM pc_rooms r
             LEFT JOIN pc_private_rooms dm ON dm.room_id=r.id
             WHERE r.id=?",
        )
        .bind(id)
        .fetch_optional(&server.pool)
        .await?
    else {
        return Ok(());
    };
    if archived {
        return Ok(());
    }
    let ch = server.channels.get_or_init(id, |ch| {
        ch.media_settings(audio, video);
        ch.private_chat.store(private_chat, Ordering::Release);
        ch.voice.store(voice, Ordering::Release);
    });
    let _order = ch.order.lock().await;
    let Some(room) = store::room(&server.pool, peer.account, id).await? else {
        return Ok(());
    };
    ch.media_settings(room.audio_enabled, room.video_enabled);
    ch.private_chat.store(room.private_chat, Ordering::Release);
    ch.voice.store(room.voice_channel, Ordering::Release);
    subscription.add_channel(id, ch.clone(), peer);
    peer.deliver(
        rmp_serde::to_vec_named(
            &serde_json::json!({"type":"room_added","info":room,"select":select}),
        )?
        .into(),
    );
    if let Some(frame) = ch
        .presence
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .1
        .clone()
    {
        peer.deliver(frame);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn handle_command(
    mut cmd: Command,
    server: &Server,
    subscription: &mut Subscription,
    peer: &Peer,
    username: &str,
    line: &direct::Line,
    call: &mut calls::Session,
    upload: &mut files::Upload,
) -> Result<()> {
    let result = match &mut cmd {
        Command::Ping => {
            peer.deliver(rmp_serde::to_vec_named(&serde_json::json!({"type":"pong"}))?.into());
            Ok(())
        }
        Command::ListAssets { after } => assets::list(&server.pool, peer, *after).await,
        Command::AssetData {
            id,
            offset,
            request_id,
        } => assets::data(&server.pool, peer, *id, *offset, request_id).await,
        Command::CreateAsset { .. } | Command::DeleteAsset { .. } => async {
            let request_id = match &cmd {
                Command::CreateAsset {
                    room, request_id, ..
                } => {
                    {
                        let _guard = server.membership.read().await;
                        subscription.access(room).context("Sin acceso al canal.")?;
                    }
                    assets::create(&server.pool, peer.account, upload, &cmd).await?;
                    *upload = Default::default();
                    request_id
                }
                Command::DeleteAsset { id, request_id } => {
                    assets::delete(&server.pool, peer.account, *id).await?;
                    request_id
                }
                _ => unreachable!(),
            };
            peer.deliver(
                rmp_serde::to_vec_named(
                    &serde_json::json!({"type":"asset_saved","request_id":request_id}),
                )?
                .into(),
            );
            line.assets_changed();
            Ok(())
        }
        .await,
        Command::CheckUpdate { platform } => async {
            anyhow::ensure!(
                matches!(platform.as_str(), "windows" | "harmony"),
                "Plataforma inválida."
            );
            let path = std::env::var_os("PRIVATECHAT_RELEASE_MANIFEST")
                .context("El servidor no publicó actualizaciones.")?;
            let doc: serde_json::Value = serde_json::from_slice(&tokio::fs::read(path).await?)?;
            let info = doc
                .get(platform.as_str())
                .context("No hay una versión publicada para este dispositivo.")?;
            peer.deliver(
                rmp_serde::to_vec_named(&serde_json::json!({"type":"release","info":info}))?.into(),
            );
            Ok(())
        }
        .await,
        Command::Preview { room, message, url } => async {
            let channel = subscription
                .access(room)
                .context("Sin acceso al canal.")?
                .clone();
            anyhow::ensure!(
                !channel.voice.load(Ordering::Acquire),
                "Elegí un canal de texto."
            );
            anyhow::ensure!(url.len() <= 2048, "Enlace demasiado largo.");
            let body: String = sqlx::query_scalar(
                "SELECT body FROM pc_messages WHERE room_id=? AND id=? AND NOT deleted",
            )
            .bind(*room)
            .bind(*message)
            .fetch_one(&server.pool)
            .await?;
            anyhow::ensure!(
                body.contains(url.as_str()),
                "El enlace no pertenece al mensaje."
            );
            let slot = server
                .preview_slots
                .clone()
                .try_acquire_owned()
                .context("Hay otras vistas previas en curso.")?;
            let (target, url, room, message) = (peer.clone(), url.clone(), *room, *message);
            tokio::spawn(async move {
                let _slot = slot;
                let preview = tokio::time::timeout(Duration::from_secs(6), previews::fetch(&url))
                    .await
                    .ok()
                    .and_then(Result::ok);
                if !target.closed.is_cancelled() && !channel.archived.load(Ordering::Acquire) {
                    target.deliver(
                        rmp_serde::to_vec_named(&serde_json::json!({"type":"preview","room":room,"message":message,"url":url,"preview":preview}))
                            .expect("serializable preview")
                            .into(),
                    );
                }
            });
            Ok(())
        }
        .await,
        Command::PrivateChat { username } => async {
            let (room, other) = store::private_room(&server.pool, peer.account, username).await?;
            line.room_created(room, Some((peer.account, other)));
            add_room(server, subscription, peer, room, true).await
        }
        .await,
        Command::CreateRoom {
            name,
            voice_channel,
            description,
            audio_enabled,
            video_enabled,
            allowed_roles,
        } => async {
            let room = admin::create(
                &server.pool,
                peer.account,
                name,
                *voice_channel,
                description,
                *audio_enabled,
                *video_enabled,
                allowed_roles,
            )
            .await?;
            line.room_created(room, None);
            add_room(server, subscription, peer, room, true).await?;
            line.roles_changed();
            Ok(())
        }
        .await,
        Command::ListRoles => roles::list_state(&server.pool, peer).await,
        Command::SaveRole {
            id,
            name,
            color,
            priority,
            permissions,
        } => async {
            let _membership = server.membership.write().await;
            roles::save_role(
                &server.pool,
                peer,
                *id,
                name,
                color,
                *priority,
                *permissions,
            )
            .await?;
            line.sync_permissions(None);
            line.roles_changed();
            Ok(())
        }
        .await,
        Command::DeleteRole { id } => async {
            let _membership = server.membership.write().await;
            roles::delete_role(&server.pool, peer, *id).await?;
            line.sync_permissions(None);
            line.roles_changed();
            Ok(())
        }
        .await,
        Command::SetRoleOverride {
            room,
            role,
            allow,
            deny,
        } => async {
            let _membership = server.membership.write().await;
            roles::set_override(&server.pool, peer, *room, *role, *allow, *deny).await?;
            line.sync_permissions(None);
            line.roles_changed();
            Ok(())
        }
        .await,
        Command::SetAccountRoles { username, roles } => async {
            let _membership = server.membership.write().await;
            let target = roles::set_account_roles(&server.pool, peer, username, roles).await?;
            let profile = store::voice_profile(&server.pool, username.trim()).await?;
            for channel in server.channels.active_call_channels() {
                if let Some(active) = channel.call.lock().await.upgrade() {
                    active.refresh_profile(&profile)?;
                }
            }
            line.sync_permissions(Some(target));
            line.roles_changed();
            Ok(())
        }
        .await,
        Command::MoveMember {
            room,
            username,
            destination,
        } => async {
            let _membership = server.membership.write().await;
            let target = admin::move_member(
                &server.pool,
                subscription,
                peer,
                *room,
                username,
                *destination,
            )
            .await?;
            subscription.prune();
            if let Some(id) = destination {
                line.room_created(*id, Some((target, target)));
            }
            Ok(())
        }
        .await,
        Command::ModerateVoice {
            room,
            account,
            operation,
            destination,
        } => async {
            let _membership = server.membership.read().await;
            let channel = subscription.access(room).context("Sin acceso a la sala.")?;
            anyhow::ensure!(
                channel.voice.load(Ordering::Acquire),
                "Elegí una sala de voz."
            );
            let active = channel
                .call
                .lock()
                .await
                .upgrade()
                .context("La sala está vacía.")?;
            active
                .moderate(
                    &server.pool,
                    subscription,
                    peer.account,
                    *account,
                    *operation,
                    *destination,
                )
                .await
        }
        .await,
        Command::Profile { .. } => async {
            admin::handle(&server.pool, subscription, peer, &cmd).await?;
            let profile = store::voice_profile(&server.pool, username).await?;
            for channel in server.channels.active_call_channels() {
                if let Some(active) = channel.call.lock().await.upgrade() {
                    active.refresh_profile(&profile)?;
                }
            }
            Ok(())
        }
        .await,
        Command::SetRank { .. } => async {
            let _membership = server.membership.write().await;
            admin::handle(&server.pool, subscription, peer, &cmd).await?;
            let Command::SetRank { username, .. } = &cmd else {
                unreachable!()
            };
            let profile = store::voice_profile(&server.pool, username.trim()).await?;
            for channel in server.channels.active_call_channels() {
                if let Some(active) = channel.call.lock().await.upgrade() {
                    active.refresh_profile(&profile)?;
                }
            }
            line.account_event(
                profile.account,
                rmp_serde::to_vec_named(&serde_json::json!({"type":"my_rank","rank":profile.rank}))?
                    .into(),
            );
            line.sync_permissions(Some(profile.account));
            line.roles_changed();
            Ok(())
        }
        .await,
        Command::RoomSettings { .. }
        | Command::RenameRoom { .. }
        | Command::ArchiveRoom { .. } => async {
            let _membership = server.membership.write().await;
            admin::handle(&server.pool, subscription, peer, &cmd).await?;
            if matches!(cmd, Command::ArchiveRoom { .. }) {
                subscription.prune();
            }
            line.roles_changed();
            Ok(())
        }
        .await,
        Command::Members { .. } | Command::Avatar { .. } => {
            admin::handle(&server.pool, subscription, peer, &cmd).await
        }
        Command::Friends => friends::list(&server.pool, peer).await,
        Command::SetFriend { username, added } => {
            friends::set(&server.pool, peer, line, username, *added).await
        }
        Command::Dial { username } => line.dial(username),
        Command::Answer { id, accept } => line.answer(id, *accept),
        Command::Hangup { id } => line.hangup(id),
        Command::Call {
            room,
            session,
            request,
            action,
        } => {
            let action_result = async {
                let (channel, ended, direct_ref) = {
                    let _membership = server.membership.read().await;
                    match room {
                        protocol::CallTarget::Room(id) => {
                            let channel =
                                subscription.access(id).context("Sin acceso al canal.")?;
                            anyhow::ensure!(
                                !channel.archived.load(Ordering::Acquire),
                                "Canal archivado."
                            );
                            (channel.clone(), CancellationToken::new(), None)
                        }
                        protocol::CallTarget::Direct(id) => {
                            let call_id = uuid::Uuid::parse_str(id)?;
                            let (ch, ended) = line.access(id)?;
                            (ch, ended, Some((line.book(), call_id)))
                        }
                    }
                };
                let action =
                    serde_json::from_value(action.take()).context("Acción de llamada inválida")?;
                let caller = calls::Caller {
                    room: room.clone(),
                    peer,
                    username,
                    session,
                    ended,
                    direct: direct_ref,
                    subscription,
                    pool: &server.pool,
                };
                call.handle(channel, &server.media, caller, action).await
            }
            .await;
            let (data, error) = match action_result {
                Ok(value) => (value, None),
                Err(err) => (serde_json::Value::Null, Some(client_error(&err))),
            };
            peer.deliver(encode(&Event::CallResult {
                session,
                request: *request,
                data,
                error,
            })?);
            Ok(())
        }
        _ => dispatch(&cmd, server, subscription, peer, upload, username).await,
    };
    if let Err(err) = result {
        let (room, request_id) = error_target(&cmd);
        peer.deliver(encode(&Event::Error {
            detail: &client_error(&err),
            room,
            request_id: request_id.as_deref(),
            retry: false,
        })?);
    }
    Ok(())
}

async fn dispatch(
    cmd: &Command,
    server: &Server,
    subscription: &Subscription,
    peer: &Peer,
    upload: &mut files::Upload,
    username: &str,
) -> Result<()> {
    let room = match cmd {
        Command::History { room, .. }
        | Command::Send { room, .. }
        | Command::Read { room, .. }
        | Command::Edit { room, .. }
        | Command::Delete { room, .. }
        | Command::React { room, .. }
        | Command::Around { room, .. }
        | Command::Search { room, .. }
        | Command::Suggest { room, .. }
        | Command::Typing { room }
        | Command::Upload { room, .. }
        | Command::Attach { room, .. }
        | Command::Download { room, .. } => *room,
        _ => bail!("La sesión ya está autenticada."),
    };
    let channel = subscription
        .access(&room)
        .ok_or_else(|| anyhow!("Sin acceso al canal."))?;
    anyhow::ensure!(
        !channel.archived.load(Ordering::Acquire),
        "Canal archivado."
    );
    anyhow::ensure!(
        !channel.voice.load(Ordering::Acquire),
        "Elegí un canal de texto."
    );
    match cmd {
        Command::History { before, after, .. } => {
            let messages = store::history(&server.pool, room, *before, *after).await?;
            peer.deliver(encode(&Event::History {
                room,
                before: *before,
                after: *after,
                messages,
            })?);
        }
        Command::Suggest { prefix, .. } => {
            anyhow::ensure!(
                prefix.len() <= 32
                    && prefix
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
                "Nombre inválido."
            );
            let pattern = format!("{}%", prefix.replace('_', "!_"));
            let names: Vec<String> = sqlx::query_scalar(
                "SELECT a.username FROM pc_accounts a JOIN pc_members s ON s.account_id=a.id WHERE s.room_id=? AND a.username LIKE ? ESCAPE '!' ORDER BY a.username LIMIT 10",
            )
            .bind(room)
            .bind(pattern)
            .fetch_all(&server.pool)
            .await?;
            peer.deliver(
                rmp_serde::to_vec_named(
                    &serde_json::json!({"type":"suggestions","room":room,"prefix":prefix,"names":names}),
                )?
                .into(),
            );
        }
        Command::Typing { .. } => channel.publish_ephemeral(
            rmp_serde::to_vec_named(
                &serde_json::json!({"type":"typing","room":room,"username":username,"account":peer.account}),
            )?
            .into(),
        ),
        Command::Around { message, .. } => {
            let messages = store::around(&server.pool, room, *message).await?;
            peer.deliver(
                rmp_serde::to_vec_named(
                    &serde_json::json!({"type":"around","room":room,"message":message,"messages":messages}),
                )?
                .into(),
            );
        }
        Command::Search {
            query, before, all, ..
        } => {
            let _slot = timeout(Duration::from_secs(2), server.search_slots.acquire())
                .await
                .map_err(|_| anyhow!("Hay demasiadas búsquedas en curso. Esperá un momento."))?
                .map_err(|_| anyhow!("Servicio ocupado."))?;
            let messages =
                store::search(&server.pool, (!all).then_some(room), peer.account, query, *before)
                    .await?;
            peer.deliver(
                rmp_serde::to_vec_named(&serde_json::json!({"type":"search_results","room":room,"all":all,"query":query,"before":before,"messages":messages}))?
                    .into(),
            );
        }
        Command::Edit { message, .. }
        | Command::Delete { message, .. }
        | Command::React { message, .. } => {
            let _order = channel.order.lock().await;
            anyhow::ensure!(subscription.access(&room).is_some(), "Sin acceso al canal.");
            let (message, revision) =
                store::change(&server.pool, room, peer.account, *message, cmd).await?;
            channel.publish(
                rmp_serde::to_vec_named(
                    &serde_json::json!({"type":"changed","message":message,"history_revision":revision}),
                )?
                .into(),
                None,
            );
        }
        Command::Upload {
            transfer,
            position,
            offset,
            chunk,
            ..
        } => {
            upload
                .append_part(&server.pool, peer, room, transfer, *position, *offset, chunk)
                .await?
        }
        Command::Download {
            message,
            position,
            offset,
            ..
        } => files::download(&server.pool, peer, room, *message, *position, *offset).await?,
        Command::Send {
            request_id,
            body,
            reply_to,
            ..
        }
        | Command::Attach {
            request_id,
            body,
            reply_to,
            ..
        } => {
            let _order = channel.order.lock().await;
            anyhow::ensure!(subscription.access(&room).is_some(), "Sin acceso al canal.");
            let (message, inserted) = store::send(
                &server.pool,
                peer.account,
                room,
                request_id,
                body,
                *reply_to,
                upload.attachment(cmd)?,
            )
            .await?;
            if matches!(cmd, Command::Attach { .. }) {
                upload.clear_committed();
            }
            let frame = encode(&Event::Message { message: &message })?;
            if inserted {
                channel.publish(frame, None)
            } else {
                peer.deliver(frame)
            }
        }
        Command::Read { through, .. } => {
            let _order = channel.order.lock().await;
            anyhow::ensure!(subscription.access(&room).is_some(), "Sin acceso al canal.");
            let (through, unread) =
                store::mark_read(&server.pool, peer.account, room, *through).await?;
            if channel.private_chat.load(Ordering::Acquire) {
                channel.publish(
                    rmp_serde::to_vec_named(
                        &serde_json::json!({"type":"peer_read","room":room,"account":peer.account,"through":through}),
                    )?
                    .into(),
                    None,
                );
            }
            channel.publish(
                encode(&Event::Read {
                    room,
                    through,
                    unread,
                })?,
                Some(peer.account),
            );
        }
        _ => unreachable!(),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn repeated_failures_delay_only_that_account_and_address() {
        let throttle = Throttle::default();
        let address: IpAddr = "203.0.113.7".parse().unwrap();
        let key = ("ana".to_owned(), address);
        for _ in 0..4 {
            throttle.failed(key.clone());
            assert!(!throttle.blocked(&key));
        }
        throttle.failed(key.clone());
        assert!(throttle.blocked(&key));
        assert!(!throttle.blocked(&("ana".to_owned(), "203.0.113.8".parse().unwrap())));
        assert!(!throttle.blocked(&("luz".to_owned(), address)));
        throttle.cleared(&key);
        assert!(!throttle.blocked(&key));
    }

    #[tokio::test]
    async fn bucket_allows_a_burst_then_refuses() {
        let mut bucket = Bucket::new(3.0, 0.0);
        assert!(bucket.take() && bucket.take() && bucket.take());
        assert!(!bucket.take());
    }

    #[test]
    fn client_ip_respects_trust_proxy_flag() {
        let remote: IpAddr = "127.0.0.1".parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", "1.1.1.1, 198.51.100.42".parse().unwrap());
        assert_eq!(client_ip(remote, &headers, false), remote);
        assert_eq!(
            client_ip(remote, &headers, true),
            "198.51.100.42".parse::<IpAddr>().unwrap()
        );
        headers.insert("x-real-ip", "203.0.113.9".parse().unwrap());
        assert_eq!(
            client_ip(remote, &headers, true),
            "203.0.113.9".parse::<IpAddr>().unwrap()
        );
    }

    #[test]
    fn connections_enforce_per_ip_limit_and_release_on_drop() {
        let conns = Arc::new(Connections::default());
        let ip: IpAddr = "198.51.100.5".parse().unwrap();
        let mut guards = Vec::new();
        for _ in 0..MAX_PER_IP_WS_CONNECTIONS {
            guards.push(conns.acquire(ip).expect("within limit"));
        }
        assert!(conns.acquire(ip).is_none());
        guards.pop();
        assert!(conns.acquire(ip).is_some());
    }
}
