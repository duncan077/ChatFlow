use bytes::Bytes;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak, atomic::Ordering},
};
use tokio::sync::{Mutex as AsyncMutex, mpsc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone)]
pub struct Peer {
    pub account: u32,
    pub tx: mpsc::Sender<Bytes>,
    pub closed: CancellationToken,
    pub new_rooms: mpsc::Sender<u32>,
    pub perm_sync: mpsc::Sender<()>,
}

impl Peer {
    pub fn deliver(&self, frame: Bytes) {
        if self.tx.try_send(frame).is_err() {
            // A reconnect gets a fresh snapshot. Never silently skip durable events.
            self.closed.cancel();
        }
    }
    /// Ephemeral frames are dropped for a slow receiver rather than ending its session.
    pub fn offer(&self, frame: Bytes) {
        let _ = self.tx.try_send(frame);
    }
}

#[derive(Default)]
pub struct Channel {
    pub private_chat: std::sync::atomic::AtomicBool,
    pub voice: std::sync::atomic::AtomicBool,
    pub disabled_media: std::sync::atomic::AtomicU8,
    pub archived: std::sync::atomic::AtomicBool,
    pub presence: Mutex<(u64, Option<Bytes>)>,
    pub callers: std::sync::atomic::AtomicUsize,
    pub call: AsyncMutex<Weak<crate::calls::CallRoom>>,
    // Preserve commit and delivery order in this room without stalling other rooms.
    pub order: AsyncMutex<()>,
    peers: Mutex<HashMap<Uuid, Peer>>,
}

impl Channel {
    pub fn media_settings(&self, audio: bool, video: bool) {
        self.disabled_media.store(
            u8::from(!audio) | (u8::from(!video) << 1),
            Ordering::Release,
        );
    }
    pub fn permits_media(&self, audio: bool) -> bool {
        self.disabled_media.load(Ordering::Acquire) & (if audio { 1 } else { 2 }) == 0
    }
    pub fn remove_account(&self, account: u32, frame: Bytes) {
        self.peers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, peer| {
                if peer.account == account {
                    peer.deliver(frame.clone());
                    false
                } else {
                    true
                }
            });
    }
    pub fn publish_ephemeral(&self, frame: Bytes) {
        for peer in self
            .peers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
        {
            peer.offer(frame.clone());
        }
    }
    pub fn publish(&self, frame: Bytes, account: Option<u32>) {
        for peer in self
            .peers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
        {
            if account.is_none_or(|id| id == peer.account) {
                peer.deliver(frame.clone());
            }
        }
    }
}

#[derive(Default)]
pub struct Directory(Mutex<HashMap<u32, Weak<Channel>>>);

impl Directory {
    pub fn get_or_init(&self, id: u32, init: impl FnOnce(&Channel)) -> Arc<Channel> {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(channel) = map.get(&id).and_then(Weak::upgrade) {
            init(&channel);
            return channel;
        }
        let channel = Arc::new(Channel::default());
        init(&channel);
        if map.len() >= 1024 {
            map.retain(|_, weak| weak.strong_count() > 0);
        }
        map.insert(id, Arc::downgrade(&channel));
        channel
    }

    pub fn active_call_channels(&self) -> Vec<Arc<Channel>> {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut active = Vec::new();
        map.retain(|_, weak| match weak.upgrade() {
            Some(ch) => {
                if ch.callers.load(Ordering::Relaxed) > 0 {
                    active.push(ch);
                }
                true
            }
            None => false,
        });
        active
    }
}

pub struct Subscription {
    id: Uuid,
    pub rooms: HashMap<u32, Arc<Channel>>,
}

impl Subscription {
    pub fn access(&self, room: &u32) -> Option<&Arc<Channel>> {
        self.rooms.get(room).filter(|c| {
            !c.archived.load(Ordering::Acquire)
                && c.peers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains_key(&self.id)
        })
    }
    pub fn prune(&mut self) {
        self.rooms.retain(|_, c| {
            !c.archived.load(Ordering::Acquire)
                && c.peers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains_key(&self.id)
        });
    }
    pub fn add_channel(&mut self, id: u32, channel: Arc<Channel>, peer: &Peer) {
        channel
            .peers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(self.id, peer.clone());
        self.rooms.insert(id, channel);
    }
    pub fn remove_channel(&mut self, id: u32) -> Option<Arc<Channel>> {
        if let Some(channel) = self.rooms.remove(&id) {
            channel
                .peers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.id);
            Some(channel)
        } else {
            None
        }
    }
    pub fn open_initialized(
        directory: &Directory,
        rooms_meta: Vec<(u32, bool, bool, bool, bool)>,
        peer: &Peer,
    ) -> Self {
        let id = Uuid::new_v4();
        let mut rooms = HashMap::with_capacity(rooms_meta.len());
        for (room_id, voice, private_chat, audio, video) in rooms_meta {
            let channel = directory.get_or_init(room_id, |ch| {
                ch.media_settings(audio, video);
                ch.private_chat.store(private_chat, Ordering::Release);
                ch.voice.store(voice, Ordering::Release);
            });
            channel
                .peers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id, peer.clone());
            rooms.insert(room_id, channel);
        }
        Self { id, rooms }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        for channel in self.rooms.values() {
            channel
                .peers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.id);
        }
    }
}
