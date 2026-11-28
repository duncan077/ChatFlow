use super::{Participation, Source};
use anyhow::{Context, Result, ensure};
use mediasoup::prelude::{ConsumerId, ProducerId};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

// Only typed counters cross this boundary. No signaling payloads, user names,
// candidate addresses, free-form log messages or desktop contents.
#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    Sample,
    FirstFrameMissing,
    NoPackets,
    DecodeStalled,
    PlaybackStalled,
    Resubscribe,
    Recovered,
}

#[derive(Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub enum Metric {
    Bytes,
    Packets,
    Lost,
    Decoded,
    Presented,
    Encoded,
    Captured,
    KeyFrames,
    Width,
    Height,
    Pli,
    Fir,
    Nack,
    TargetKbps,
    RefreshCommands,
    Loss256,
    Paused,
    ReadyState,
    JitterMs,
    Freezes,
    Dropped,
    Native,
    Engine,
    KeyFramesSent,
}
pub type Counters = BTreeMap<Metric, u64>;

#[cfg(target_os = "linux")]
async fn udp_queue(port: u16) -> Option<Value> {
    let mut found = false;
    let (mut bytes, mut drops) = (0u64, 0u64);
    for file in ["/proc/net/udp", "/proc/net/udp6"] {
        let Ok(table) = tokio::fs::read_to_string(file).await else {
            continue;
        };
        for line in table.lines().skip(1) {
            let fields: Vec<_> = line.split_ascii_whitespace().collect();
            let Some(local) = fields
                .get(1)
                .and_then(|f| f.rsplit_once(':'))
                .map(|(_, port)| port)
            else {
                continue;
            };
            if u16::from_str_radix(local, 16).ok() == Some(port) {
                let Some(rx) = fields
                    .get(4)
                    .and_then(|f| f.split_once(':'))
                    .and_then(|(_, r)| u64::from_str_radix(r, 16).ok())
                else {
                    continue;
                };
                let Some(drop_count) = fields.last().and_then(|f| f.parse::<u64>().ok()) else {
                    continue;
                };
                bytes += rx;
                drops += drop_count;
                found = true;
            }
        }
    }
    found.then(|| json!({"rxQueueBytes":bytes,"socketDrops":drops}))
}
#[cfg(not(target_os = "linux"))]
async fn udp_queue(_: u16) -> Option<Value> {
    None
}

pub(super) async fn sample(
    call: &mut Participation,
    port: u16,
    producer_id: ProducerId,
    consumer_id: Option<ConsumerId>,
    event: Event,
    counters: Counters,
) -> Result<Value> {
    let consumer = match consumer_id {
        Some(id) => Some(
            call.consumers
                .get(&producer_id)
                .filter(|c| c.id() == id && !c.closed())
                .context("Suscripción de pantalla cerrada.")?,
        ),
        None => {
            ensure!(event == Event::Sample, "Evento de emisor inválido.");
            None
        }
    };
    call.health_samples
        .retain(|_, t| t.elapsed() < Duration::from_secs(2));
    if call.health_samples.contains_key(&producer_id) {
        return Ok(json!({"throttled":true}));
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
    let (producer, publisher) = {
        let mut state = call.room.state.lock().unwrap_or_else(|e| e.into_inner());
        let owner = if consumer.is_none() {
            state.members.get_mut(&call.id)
        } else {
            state.members.values_mut().find(|m| {
                m.tracks
                    .get(&Source::Screen)
                    .is_some_and(|t| t.0.id() == producer_id)
            })
        }
        .context("Pantalla cerrada.")?;
        let track = owner
            .tracks
            .get(&Source::Screen)
            .filter(|t| t.0.id() == producer_id)
            .context("Pantalla cerrada.")?;
        let producer = track.0.clone();
        if consumer.is_none() {
            owner.screen_health = Some((producer_id, {
                let sender = call.native_screen.as_ref().unwrap_or(&call.send);
                json!({"at":now,"counters":counters,"ice":sender.ice_state(),"dtls":sender.dtls_state(),"protocol":sender.ice_selected_tuple().map(|t|t.protocol())})
            }));
        }
        (
            producer,
            owner
                .screen_health
                .as_ref()
                .filter(|(id, _)| *id == producer_id)
                .map(|(_, v)| v.clone()),
        )
    };
    call.health_samples.insert(producer_id, Instant::now());
    let transport = if consumer.is_some() {
        &call.recv
    } else {
        call.native_screen.as_ref().unwrap_or(&call.send)
    };
    let mut result = json!({"at":now,"producerId":producer_id,"consumerId":consumer_id,"event":event,
        "protocol":transport.ice_selected_tuple().map(|t|t.protocol()),"ice":transport.ice_state(),"dtls":transport.dtls_state(),"publisher":publisher});
    if let Some(c) = consumer {
        // mediasoup's simple consumer may report only the outbound stream.
        let (input, output) = tokio::try_join!(producer.get_stats(), c.get_stats())?;
        result["sfuIn"] = json!(input);
        result["sfuConsumer"] = json!(output);
        result["receiver"] = json!(counters);
        result["paused"] = json!(c.paused() || c.producer_paused());
        result["udpPort"] = json!(udp_queue(port).await);
        if matches!(
            event,
            Event::FirstFrameMissing | Event::NoPackets | Event::DecodeStalled
        ) {
            result["keyFrameRequested"] = json!(c.request_key_frame().await.is_ok());
        }
    }
    eprintln!("screen_health {result}");
    Ok(result)
}
