use crate::hub::{Channel, Peer};
use anyhow::{Result, anyhow, ensure};
use serde_json::json;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Default)]
pub struct Book {
    online: HashMap<Uuid, (String, Peer)>,
    calls: HashMap<Uuid, Invitation>,
}

struct Invitation {
    caller: Uuid,
    caller_account: u32,
    target_account: u32,
    recipient: Option<Uuid>,
    channel: Arc<Channel>,
    ended: CancellationToken,
    ringing: CancellationToken,
}

fn notify(peer: &Peer, id: Uuid, stage: &str, name: &str) {
    let event = json!({"type":"direct_state","id":id,"stage":stage,"peer":name});
    peer.deliver(
        rmp_serde::to_vec_named(&event)
            .expect("serializable invitation")
            .into(),
    );
}

impl Book {
    pub fn end(&mut self, id: Uuid, reason: &str) {
        if let Some(call) = self.calls.remove(&id) {
            call.ringing.cancel();
            call.ended.cancel();
            for (key, (_, peer)) in &self.online {
                if *key == call.caller || peer.account == call.target_account {
                    let event =
                        json!({"type":"direct_state","id":id,"stage":"ended","reason":reason});
                    peer.deliver(
                        rmp_serde::to_vec_named(&event)
                            .expect("serializable call end")
                            .into(),
                    );
                }
            }
        }
    }
}

pub struct Line {
    book: Arc<Mutex<Book>>,
    id: Uuid,
}

impl Line {
    pub fn open(book: &Arc<Mutex<Book>>, name: &str, peer: Peer) -> Self {
        let id = Uuid::new_v4();
        book.lock()
            .unwrap_or_else(|e| e.into_inner())
            .online
            .insert(id, (name.to_string(), peer));
        Self {
            id,
            book: book.clone(),
        }
    }
    pub fn book(&self) -> Arc<Mutex<Book>> {
        self.book.clone()
    }
    pub fn assets_changed(&self) {
        let frame: bytes::Bytes = rmp_serde::to_vec_named(&json!({"type":"assets_changed"}))
            .expect("serializable event")
            .into();
        for (_, peer) in self
            .book
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .online
            .values()
        {
            peer.deliver(frame.clone());
        }
    }
    pub fn friends_changed(&self, account: u32) {
        let frame: bytes::Bytes = rmp_serde::to_vec_named(&json!({"type":"friends_changed"}))
            .expect("serializable event")
            .into();
        self.account_event(account, frame);
    }
    pub fn account_event(&self, account: u32, frame: bytes::Bytes) {
        for (_, peer) in self
            .book
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .online
            .values()
            .filter(|(_, p)| p.account == account)
        {
            peer.deliver(frame.clone());
        }
    }
    pub fn room_created(&self, room: u32, recipients: Option<(u32, u32)>) {
        for (id, (_, peer)) in &self.book.lock().unwrap_or_else(|e| e.into_inner()).online {
            if *id != self.id
                && recipients.is_none_or(|(a, b)| peer.account == a || peer.account == b)
                && peer.new_rooms.try_send(room).is_err()
            {
                peer.closed.cancel();
            }
        }
    }
    pub fn sync_permissions(&self, target: Option<u32>) {
        for (_, peer) in self
            .book
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .online
            .values()
        {
            if target.is_none_or(|id| peer.account == id) {
                let _ = peer.perm_sync.try_send(());
            }
        }
    }
    pub fn roles_changed(&self) {
        let frame: bytes::Bytes = rmp_serde::to_vec_named(&json!({"type":"roles_changed"}))
            .expect("serializable event")
            .into();
        for (_, peer) in self
            .book
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .online
            .values()
        {
            peer.offer(frame.clone());
        }
    }
    pub fn dial(&self, name: &str) -> Result<()> {
        let mut book = self.book.lock().unwrap_or_else(|e| e.into_inner());
        let (caller, me) = &book.online[&self.id];
        let (name, other) = book
            .online
            .values()
            .find(|(n, _)| n.eq_ignore_ascii_case(name.trim()))
            .ok_or_else(|| anyhow!("Ese usuario no está conectado."))?;
        ensure!(me.account != other.account, "Elegí otra cuenta.");
        ensure!(
            !book.calls.values().any(|c| [me.account, other.account]
                .iter()
                .any(|id| *id == c.caller_account || *id == c.target_account)),
            "Una de las cuentas ya tiene una llamada privada."
        );
        let id = Uuid::new_v4();
        let ended = CancellationToken::new();
        let ringing = CancellationToken::new();
        let invitation = Invitation {
            caller: self.id,
            caller_account: me.account,
            target_account: other.account,
            recipient: None,
            channel: Arc::default(),
            ended: ended.clone(),
            ringing: ringing.clone(),
        };
        notify(me, id, "outgoing", name);
        for (_, peer) in book
            .online
            .values()
            .filter(|(_, p)| p.account == other.account)
        {
            notify(peer, id, "incoming", caller);
        }
        book.calls.insert(id, invitation);
        let weak = Arc::downgrade(&self.book);
        tokio::spawn(async move {
            tokio::select! {
                _ = ended.cancelled() => return,
                _ = ringing.cancelled() => return,
                _ = tokio::time::sleep(Duration::from_secs(45)) => {}
            }
            if let Some(book) = weak.upgrade() {
                let mut book = book.lock().unwrap_or_else(|e| e.into_inner());
                if book.calls.get(&id).is_some_and(|c| c.recipient.is_none()) {
                    book.end(id, "La invitación venció.");
                }
            }
        });
        Ok(())
    }
    pub fn answer(&self, id: &str, accept: bool) -> Result<()> {
        let id = Uuid::parse_str(id)?;
        let mut book = self.book.lock().unwrap_or_else(|e| e.into_inner());
        let account = book.online[&self.id].1.account;
        let call = book
            .calls
            .get_mut(&id)
            .ok_or_else(|| anyhow!("La invitación terminó."))?;
        ensure!(
            call.target_account == account && call.recipient.is_none(),
            "Invitación no disponible."
        );
        if !accept {
            book.end(id, "Llamada rechazada.");
            return Ok(());
        }
        call.recipient = Some(self.id);
        call.ringing.cancel();
        let caller = call.caller;
        let (name, peer) = &book.online[&caller];
        notify(peer, id, "accepted", &book.online[&self.id].0);
        for (key, (_, other)) in &book.online {
            if other.account == account {
                notify(
                    other,
                    id,
                    if *key == self.id { "accepted" } else { "ended" },
                    name,
                );
            }
        }
        Ok(())
    }
    pub fn access(&self, id: &str) -> Result<(Arc<Channel>, CancellationToken)> {
        let book = self.book.lock().unwrap_or_else(|e| e.into_inner());
        let call = book
            .calls
            .get(&Uuid::parse_str(id)?)
            .filter(|call| {
                call.recipient.is_some()
                    && (call.caller == self.id || call.recipient == Some(self.id))
            })
            .ok_or_else(|| anyhow!("Sin acceso a esta llamada privada."))?;
        Ok((call.channel.clone(), call.ended.clone()))
    }
    pub fn hangup(&self, id: &str) -> Result<()> {
        let id = Uuid::parse_str(id)?;
        let mut book = self.book.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(call) = book.calls.get(&id) {
            ensure!(
                call.caller == self.id || call.recipient == Some(self.id),
                "Sin acceso a la llamada."
            );
            book.end(id, "Llamada finalizada.");
        }
        Ok(())
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        let mut book = self.book.lock().unwrap_or_else(|e| e.into_inner());
        let removed = book.online.remove(&self.id);
        let Some((_, peer)) = removed else { return };
        let last_device = !book.online.values().any(|(_, p)| p.account == peer.account);
        let ended: Vec<_> = book
            .calls
            .iter()
            .filter(|(_, c)| {
                c.caller == self.id
                    || c.recipient == Some(self.id)
                    || (last_device && c.target_account == peer.account)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in ended {
            book.end(id, "El otro participante se desconectó.");
        }
    }
}
