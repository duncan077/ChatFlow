export async function captureDesktop({ width, height, fps, windowId, monitorId }, stillSharing, onFailure) {
  if (!window.MediaStreamTrackGenerator || !window.VideoFrame)
    throw new Error("Este WebView no permite captura nativa.");
  const invoke = window.__TAURI__.core.invoke,
    id = crypto.randomUUID();
  const track = new MediaStreamTrackGenerator({ kind: "video" });
  const writer = track.writable.getWriter();
  let stopped = false;
  const stop = () => {
    if (stopped) return;
    stopped = true;
    track.stop();
    invoke("stop_capture", { id }).catch(() => {});
    writer.abort().catch(() => {});
  };
  try {
    const backend = await invoke("start_capture", { id, width, fps, windowId, monitorId });
    if (!stillSharing()) {
      stop();
      throw new Error("La llamada terminó.");
    }
    const pump = async () => {
      try {
        while (!stopped && stillSharing()) {
          await writer.ready;
          const data = await invoke("capture_frame", { id });
          if (stopped || !stillSharing()) break;
          const frame = new VideoFrame(data, {
            format: "I420",
            codedWidth: width,
            codedHeight: height,
            timestamp: Math.round(performance.now() * 1000),
          });
          try {
            await writer.write(frame);
          } finally {
            frame.close();
          }
        }
      } catch (err) {
        if (!stopped) onFailure(String(err));
      } finally {
        stop();
      }
    };
    pump();
    return { stream: new MediaStream([track]), stop, backend };
  } catch (err) {
    stop();
    throw err;
  }
}
