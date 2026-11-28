use serde::{Deserialize, Serialize};

pub mod perms {
    pub const VIEW_CHANNEL: u64 = 1 << 0;
    pub const SEND_MESSAGES: u64 = 1 << 1;
    pub const ATTACH_FILES: u64 = 1 << 2;
    pub const ADD_REACTIONS: u64 = 1 << 3;
    pub const USE_STICKERS: u64 = 1 << 4;
    pub const ADD_ASSETS: u64 = 1 << 5;
    pub const CONNECT_VOICE: u64 = 1 << 6;
    pub const SPEAK: u64 = 1 << 7;
    pub const VIDEO_SHARE: u64 = 1 << 8;
    pub const PLAY_SOUNDS: u64 = 1 << 9;
    pub const ADD_SOUNDS: u64 = 1 << 10;
    pub const MODERATE_MESSAGES: u64 = 1 << 11;
    pub const MODERATE_MEMBERS: u64 = 1 << 12;
    pub const MANAGE_CHANNELS: u64 = 1 << 13;
    pub const MANAGE_ROLES: u64 = 1 << 14;

    pub const ALL: u64 = (1 << 15) - 1;

    pub const CHANNEL_SCOPED: u64 = VIEW_CHANNEL
        | SEND_MESSAGES
        | ATTACH_FILES
        | ADD_REACTIONS
        | USE_STICKERS
        | CONNECT_VOICE
        | SPEAK
        | VIDEO_SHARE
        | PLAY_SOUNDS;

    pub const DEFAULT_MEMBER: u64 = VIEW_CHANNEL
        | SEND_MESSAGES
        | ATTACH_FILES
        | ADD_REACTIONS
        | USE_STICKERS
        | ADD_ASSETS
        | CONNECT_VOICE
        | SPEAK
        | VIDEO_SHARE
        | PLAY_SOUNDS;

    pub const DEFAULT_MOD: u64 =
        DEFAULT_MEMBER | ADD_SOUNDS | MODERATE_MESSAGES | MODERATE_MEMBERS;

    pub const DEFAULT_ADMIN: u64 = DEFAULT_MOD | MANAGE_CHANNELS | MANAGE_ROLES;
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CallTarget {
    Room(u32),
    Direct(String),
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Moderation {
    Mute,
    Unmute,
    Kick,
    Disconnect,
    Move,
}

#[derive(Serialize, Deserialize)]
pub struct FileSpec {
    pub name: String,
    pub size: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
    ResumeSession {
        username: String,
        token: String,
    },
    Logout,
    Login {
        username: String,
        password: String,
    },
    Register {
        username: String,
        password: String,
    },
    History {
        room: u32,
        before: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        after: Option<u32>,
    },
    Send {
        sticker: Option<u32>,
        room: u32,
        request_id: String,
        body: String,
        reply_to: Option<u32>,
    },
    PrivateChat {
        username: String,
    },
    Friends,
    ListAssets {
        after: u32,
    },
    AssetData {
        id: u32,
        offset: u32,
        request_id: String,
    },
    CreateAsset {
        room: u32,
        request_id: String,
        kind: String,
        name: String,
        size: u32,
    },
    DeleteAsset {
        id: u32,
        request_id: String,
    },
    /// Application-level keepalive for clients that cannot observe WebSocket pings.
    Ping,
    SetFriend {
        username: String,
        added: bool,
    },
    CreateRoom {
        name: String,
        #[serde(default)]
        voice_channel: bool,
        #[serde(default)]
        description: String,
        #[serde(default = "enabled")]
        audio_enabled: bool,
        #[serde(default = "enabled")]
        video_enabled: bool,
        #[serde(default)]
        allowed_roles: Vec<u32>,
    },
    ListRoles,
    SaveRole {
        id: Option<u32>,
        name: String,
        #[serde(default)]
        color: String,
        #[serde(default)]
        priority: u32,
        permissions: u64,
    },
    DeleteRole {
        id: u32,
    },
    SetRoleOverride {
        room: u32,
        role: u32,
        allow: u64,
        deny: u64,
    },
    SetAccountRoles {
        username: String,
        roles: Vec<u32>,
    },
    RenameRoom {
        room: u32,
        name: String,
    },
    RoomSettings {
        room: u32,
        description: String,
        audio_enabled: bool,
        video_enabled: bool,
    },
    ArchiveRoom {
        room: u32,
    },
    Preview {
        room: u32,
        message: u32,
        url: String,
    },
    CheckUpdate {
        platform: String,
    },
    ModerateVoice {
        room: u32,
        account: u32,
        operation: Moderation,
        destination: Option<u32>,
    },
    MoveMember {
        room: u32,
        username: String,
        destination: Option<u32>,
    },
    Members {
        room: Option<u32>,
    },
    SetRank {
        username: String,
        rank: u32,
    },
    Avatar {
        id: String,
    },
    Profile {
        avatar_png: Option<String>,
        display_name: String,
        avatar_url: Option<String>,
    },
    Edit {
        room: u32,
        message: u32,
        body: String,
    },
    Delete {
        room: u32,
        message: u32,
    },
    React {
        room: u32,
        message: u32,
        emoji: String,
        enabled: bool,
    },
    Around {
        room: u32,
        message: u32,
    },
    Search {
        room: u32,
        #[serde(default)]
        all: bool,
        query: String,
        before: Option<u32>,
    },
    Suggest {
        room: u32,
        prefix: String,
    },
    Typing {
        room: u32,
    },
    Upload {
        #[serde(default)]
        position: u8,
        room: u32,
        transfer: String,
        offset: u32,
        chunk: String,
    },
    Attach {
        #[serde(default)]
        extra_files: Vec<FileSpec>,
        room: u32,
        request_id: String,
        name: String,
        body: String,
        reply_to: Option<u32>,
        size: u32,
    },
    Download {
        #[serde(default)]
        position: u8,
        room: u32,
        message: u32,
        offset: u32,
    },
    Read {
        room: u32,
        through: u32,
    },
    Call {
        room: CallTarget,
        session: String,
        request: u32,
        action: serde_json::Value,
    },
    Dial {
        username: String,
    },
    Answer {
        id: String,
        accept: bool,
    },
    Hangup {
        id: String,
    },
}

#[derive(Serialize, Deserialize)]
#[cfg_attr(feature = "database", derive(sqlx::FromRow))]
pub struct ChatMessage {
    pub id: u32,
    pub room: u32,
    pub author_id: u32,
    pub username: String,
    pub body: String,
    pub reply_to: Option<u32>,
    pub edited: bool,
    pub deleted: bool,
    pub reactions: Option<String>,
    #[serde(default)]
    pub sticker: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_files: Option<String>,
    pub filename: Option<String>,
    pub filesize: Option<u32>,
    pub sent_ms: i64,
    pub request_id: String,
}

fn enabled() -> bool {
    true
}
fn default_room_perms() -> u64 {
    perms::DEFAULT_MEMBER
}

#[derive(Serialize, Deserialize)]
#[cfg_attr(feature = "database", derive(sqlx::FromRow))]
pub struct Room {
    #[serde(default)]
    pub history_revision: u64,
    pub id: u32,
    pub name: String,
    pub private_chat: bool,
    #[serde(default)]
    pub description: String,
    #[serde(default = "enabled")]
    pub audio_enabled: bool,
    #[serde(default = "enabled")]
    pub video_enabled: bool,
    pub voice_channel: bool,
    pub last_read: u32,
    #[serde(default)]
    pub peer_read: Option<u32>,
    pub latest: u32,
    pub unread: i64,
    #[serde(default = "default_room_perms")]
    #[cfg_attr(feature = "database", sqlx(default))]
    pub permissions: u64,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event<'a> {
    CallResult {
        session: &'a str,
        request: u32,
        data: serde_json::Value,
        error: Option<String>,
    },
    SessionExpired,
    LoggedOut,
    Ready {
        token: &'a str,
        profile: (Option<String>, Option<String>),
        active_calls: Vec<(u32, usize)>,
        rank: u32,
        permissions: u64,
        account: u32,
        username: &'a str,
        rooms: &'a [Room],
        /// The server answers `ping` commands with a `pong` event.
        ping: bool,
    },
    History {
        room: u32,
        before: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        after: Option<u32>,
        messages: Vec<ChatMessage>,
    },
    Message {
        message: &'a ChatMessage,
    },
    Read {
        room: u32,
        through: u32,
        unread: i64,
    },
    Error {
        detail: &'a str,
        room: Option<u32>,
        request_id: Option<&'a str>,
        /// Sign-in failed for a temporary reason: the client keeps its session and retries.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        retry: bool,
    },
}
