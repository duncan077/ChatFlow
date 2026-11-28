use async_trait::async_trait;
use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};
use tokio::{sync::Mutex, time::Instant};
use webrtc::{
    interceptor::{
        Attributes, Error, Interceptor, InterceptorBuilder, RTCPReader, RTCPWriter, RTPReader,
        RTPWriter, stream_info::StreamInfo,
    },
    rtp::packet::Packet,
    util::marshal::MarshalSize,
};

// Register closest to SRTP so both the encoder and the NACK responder use this clock.
#[derive(Clone)]
pub struct ScreenPacer(pub Arc<AtomicU32>);

impl InterceptorBuilder for ScreenPacer {
    fn build(&self, _: &str) -> Result<Arc<dyn Interceptor + Send + Sync>, Error> {
        Ok(Arc::new(self.clone()))
    }
}

#[async_trait]
impl Interceptor for ScreenPacer {
    async fn bind_local_stream(
        &self,
        _: &StreamInfo,
        writer: Arc<dyn RTPWriter + Send + Sync>,
    ) -> Arc<dyn RTPWriter + Send + Sync> {
        Arc::new(PacedWriter {
            writer,
            kbps: self.0.clone(),
            due: Mutex::new(Instant::now()),
        })
    }
    async fn bind_rtcp_reader(
        &self,
        reader: Arc<dyn RTCPReader + Send + Sync>,
    ) -> Arc<dyn RTCPReader + Send + Sync> {
        reader
    }
    async fn bind_rtcp_writer(
        &self,
        writer: Arc<dyn RTCPWriter + Send + Sync>,
    ) -> Arc<dyn RTCPWriter + Send + Sync> {
        writer
    }
    async fn bind_remote_stream(
        &self,
        _: &StreamInfo,
        reader: Arc<dyn RTPReader + Send + Sync>,
    ) -> Arc<dyn RTPReader + Send + Sync> {
        reader
    }
    async fn unbind_local_stream(&self, _: &StreamInfo) {}
    async fn unbind_remote_stream(&self, _: &StreamInfo) {}
    async fn close(&self) -> Result<(), Error> {
        Ok(())
    }
}

struct PacedWriter {
    writer: Arc<dyn RTPWriter + Send + Sync>,
    kbps: Arc<AtomicU32>,
    due: Mutex<Instant>,
}

#[async_trait]
impl RTPWriter for PacedWriter {
    async fn write(&self, packet: &Packet, attrs: &Attributes) -> Result<usize, Error> {
        let mut due = self.due.lock().await;
        let now = Instant::now();
        let quantum = Duration::from_millis(3);
        if *due > now + quantum {
            // std uses a high-resolution waitable timer on supported Windows versions.
            // A coalesced runtime timer can turn a 3 ms media batch into a 16 ms stall.
            let deadline = *due;
            let _ = tokio::task::spawn_blocking(move || {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if !remaining.is_zero() {
                    std::thread::sleep(remaining);
                }
            })
            .await;
        }
        // Bound idle credit even if the socket or the Windows timer stalled.
        if let Some(floor) = Instant::now().checked_sub(quantum) {
            *due = (*due).max(floor);
        }
        let bytes = packet.marshal_size() + 64; // IPv6, UDP and SRTP authentication
        let kbps = self.kbps.load(Ordering::Relaxed).max(1);
        let secs = bytes as f64 * 8.0 / (f64::from(kbps) * 1000.0);
        if secs.is_finite() && secs > 0.0 {
            *due += Duration::from_secs_f64(secs);
        }
        self.writer.write(packet, attrs).await
    }
}
