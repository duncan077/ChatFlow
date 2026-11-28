// One history for the app, kept after leaving a call so a freeze can be reported later.
// Store only opaque media IDs and counters, never URLs, SDP or device labels.
const storageKey = "privatechat.screenHealth.v1";
const records = [];
try {
  const saved = JSON.parse(localStorage.getItem(storageKey) || "[]");
  records.push(...saved.filter(row=>row.at > Date.now()-86400000).slice(-96));
} catch {}
function record(row) {
  records.push({at:Date.now(),...row});
  if(records.length>96) records.shift();
  try {localStorage.setItem(storageKey,JSON.stringify(records));} catch {}
}
export function nativeScreenEnded(producerId,reason) { if(producerId) record({producerId,event:"native_ended",reason}); }
const engineNames = ["WebRTC","GStreamer","FFmpeg"];
const exportButton = document.getElementById("copy-screen-health");
exportButton.onclick = async () => {
  const output=JSON.stringify({schema:1,engineNames,events:records},null,2);
  const status=document.getElementById("screen-health-status");
  try {
    await navigator.clipboard.writeText(output);
    status.textContent="Diagnóstico copiado ("+records.length+" registros).";
  } catch {
    const field=document.getElementById("screen-health-text");
    field.hidden=false;field.value=output;field.select();
    status.textContent="Seleccioná y copiá el diagnóstico.";
  }
};

function numbers(fields) {
  return Object.fromEntries(Object.entries(fields).filter(([,v])=>Number.isFinite(v) && v>=0)
    .map(([k,v])=>[k,Math.round(v)]));
}

// Use the same producer ID on the publisher, worker and viewer. Signaling is
// optional on older servers. A diagnostic timeout must never end a call.
export function watchScreen({endpoint,video,producerId,sending,backend,signal,rebuild,recovering=false,canRebuild}) {
  let stopped=false,timer,frameCallback,presented,lastSnapshot,lastTime=performance.now();
  let lastReport=-Infinity, lastRepair=-Infinity, attempts=0, previousSfuPackets;
  const consumerId=sending ? undefined : endpoint.id;
  function samplePresentation() {
    if(!sending && video.requestVideoFrameCallback && frameCallback===undefined) {
      frameCallback=video.requestVideoFrameCallback((_,frame)=>{
        presented=frame.presentedFrames;frameCallback=undefined;
      });
    }
  }
  function stop() {
    stopped=true;clearTimeout(timer);
    observer?.disconnect?.();
    if(frameCallback!==undefined) video.cancelVideoFrameCallback(frameCallback);
  }
  let serverAdvanced=false;
  let inView=true;
  const observer=!sending && new IntersectionObserver(([entry])=>{ inView=entry.isIntersecting; });
  if(observer) observer.observe(video);
  async function report(event,counters) {
    lastReport=performance.now();
    const row={producerId,consumerId,event,counters};
    try {
      const server=await signal?.(row);
      if(stopped)return;
      if(server && !server.throttled) {
        row.server=server;
        const output=server.sfuConsumer?.find(s=>!Object.hasOwn(s,"bitrateByLayer"));
        if(output) {
          serverAdvanced=previousSfuPackets!==undefined && output.packetCount>previousSfuPackets;
          previousSfuPackets=output.packetCount;
        }
      }
    } catch {row.signaling="unavailable";}
    if(!stopped)record(row);
  }
  async function tick() {
    try {
      const stats=await endpoint.getStats();
      if(stopped)return;
      const s=[...stats.values()].find(r=>r.type===(sending?"outbound-rtp":"inbound-rtp") &&
        !/\/(rtx|red|ulpfec|flexfec)/i.test(stats.get(r.codecId)?.mimeType || "")) || {};
      const quality=sending ? undefined : video.getVideoPlaybackQuality?.();
      const counters=numbers(sending ? {
        bytes:s.bytesSent,packets:s.packetsSent,encoded:s.framesEncoded,keyFrames:s.keyFramesEncoded,
        width:s.frameWidth,height:s.frameHeight,pli:s.pliCount,nack:s.nackCount,
        engine:backend?.includes("GStreamer")?1:backend?.includes("FFmpeg")?2:0,
        native:Number(Boolean(stats.screenHealth)),...stats.screenHealth
      } : {
        bytes:s.bytesReceived,packets:s.packetsReceived,lost:s.packetsLost,decoded:s.framesDecoded,
        presented:presented ?? (quality && quality.totalVideoFrames-quality.droppedVideoFrames),
        keyFrames:s.keyFramesDecoded,width:s.frameWidth,height:s.frameHeight,pli:s.pliCount,
        fir:s.firCount,nack:s.nackCount,jitterMs:s.jitter*1000,freezes:s.freezeCount,
        dropped:s.framesDropped,paused:Number(video.paused),readyState:video.readyState
      });
      samplePresentation();
      const now=performance.now();
      let event="sample", reset=false;
      if(!sending) {
        const fullscreen=document.fullscreenElement;
        const visible=inView && !document.hidden && (!fullscreen || fullscreen.contains(video)) && video.getClientRects().length>0;
        const decoded=(counters.decoded||0)>(lastSnapshot?.decoded||0);
        const shown=(counters.presented||0)>(lastSnapshot?.presented||0);
        const traffic=(counters.packets||0)>(lastSnapshot?.packets||0);
        if(!visible || (decoded && (shown || counters.presented===undefined))) {
          if(visible && (attempts || recovering)) {event="recovered";recovering=false;}
          attempts=0;lastTime=now;
        } else if(now-lastTime>=6000 && now-lastRepair>=7000) {
          const reason=!counters.decoded?"first_frame_missing":decoded?"playback_stalled":traffic?"decode_stalled":"no_packets";
          if(video.paused) video.play().catch(()=>{});
          // A static source can send nothing. Confirm forwarding at the SFU
          // before repeatedly replacing a working subscription to a still image.
          if(reason!=="no_packets" || !attempts || serverAdvanced) {
            reset=attempts>=(reason==="playback_stalled"?2:1) && canRebuild();
            event=reset?"resubscribe":reason;
            lastRepair=now;attempts++;
            if(reason==="playback_stalled" && !reset) {
              // First wake the renderer in place. Rebinding a healthy decoder
              // clears the displayed image and resets presentedFrames.
              if(attempts===1) video.pause();
              else video.srcObject=new MediaStream([endpoint.track]);
              video.play().catch(()=>{});
              if(frameCallback!==undefined)video.cancelVideoFrameCallback(frameCallback);
              presented=undefined;frameCallback=undefined;
            }
          }
        }
      }
      // A sub-second freeze can be over before the watchdog needs to repair it.
      // Capture the worker counters near the incident instead of waiting 20 s.
      const incident=!sending && lastSnapshot && (counters.freezes>lastSnapshot.freezes || counters.pli>lastSnapshot.pli);
      lastSnapshot=counters;
      if(event!=="sample" || now-lastReport >= (incident?2000:sending?8000:20000)) await report(event,counters);
      if(!stopped && reset)rebuild();
    } catch {
      if(!stopped && performance.now()-lastReport>10000) {
        lastReport=performance.now();record({producerId,consumerId,event:"stats_unavailable"});
      }
    } finally {
      if(!stopped)timer=setTimeout(tick,sending?8000:2000);
    }
  }
  samplePresentation();
  timer=setTimeout(tick,sending?250:800);
  return stop;
}
