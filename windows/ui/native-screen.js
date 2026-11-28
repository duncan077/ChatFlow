import { nativeScreenEnded } from "./screen-health.js";
import sdp from "sdp-transform";

// The native sender has one video m-line. mediasoup signals the same ICE,
// DTLS and RTP settings as the other transports in the call.
function negotiate(offerText) {
  const offer = sdp.parse(offerText);
  const video = offer.media?.find(m => m.type === "video");
  const codec = video?.rtp?.find(c => /^(H264|AV1)$/i.test(c.codec));
  const cname = video?.ssrcs?.find(s => s.attribute === "cname");
  const fingerprint = video?.fingerprint || offer.fingerprint;
  if (!video || !codec || !cname || !fingerprint) {
    throw Error("La oferta SDP de captura nativa está incompleta.");
  }
  const fmtp = (video.fmtp || []).filter(f => f.payload === codec.payload);
  const rtcpFb = (video.rtcpFb || []).filter(f => f.payload === codec.payload && f.type === "nack");
  const rtpParameters = {
    mid:String(video.mid),
    codecs:[{mimeType:"video/"+codec.codec,payloadType:codec.payload,clockRate:codec.rate,
      parameters:sdp.parseParams(fmtp[0]?.config || ""),rtcpFeedback:rtcpFb.map(f=>({type:f.type,parameter:f.subtype || ""}))}],
    headerExtensions:[],encodings:[{ssrc:cname.id}],rtcp:{cname:cname.value,reducedSize:true},
  };
  return {rtpParameters,dtlsParameters:{role:"client",fingerprints:[{algorithm:fingerprint.type,value:fingerprint.hash}]},
    answer(transport) {
      const ice=transport?.iceParameters;
      const fp=transport?.dtlsParameters?.fingerprints?.find(f=>f.algorithm==="sha-256");
      if (!ice || !fp || !Array.isArray(transport.iceCandidates)) {
        throw Error("La respuesta de transporte WebRTC está incompleta.");
      }
      return sdp.write({version:0,origin:offer.origin,name:"PrivateChat",timing:{start:0,stop:0},
        icelite:"ice-lite",groups:[{type:"BUNDLE",mids:String(video.mid)}],
        media:[{type:"video",port:7,protocol:video.protocol,payloads:String(codec.payload),mid:video.mid,
          connection:{version:4,ip:"0.0.0.0"},direction:"recvonly",setup:"passive",
          fingerprint:{type:fp.algorithm,hash:fp.value},iceUfrag:ice.usernameFragment,icePwd:ice.password,
          candidates:transport.iceCandidates.map(c=>({foundation:c.foundation,component:1,transport:c.protocol,
            priority:c.priority,ip:c.address || c.ip,port:c.port,type:c.type,tcptype:c.tcpType})),
          endOfCandidates:"end-of-candidates",rtcpMux:"rtcp-mux",rtp:[codec],fmtp,rtcpFb}]});
    }};
}

export async function nativeScreen(options, call, request, active, onFailure) {
  if (typeof window.chrome?.webview?.getTextureStream !== "function")
    throw Error("Esta versión de WebView2 no admite la vista previa D3D11.");
  const {invoke,Channel}=window.__TAURI__.core;
  const id=crypto.randomUUID(), ended=new Channel();
  let track, published, ready=false, stopping, failure, observer, visibilityChanged;
  const stop=()=>{
    if(!stopping) {
      stopping=invoke("stop_native_screen",{id}).catch(()=>{});
      observer?.disconnect();
      if (visibilityChanged) document.removeEventListener("visibilitychange", visibilityChanged);
      track?.stop();
    }
    return stopping;
  };
  try {
    ended.onmessage=reason=>{failure=reason;if(!stopping)nativeScreenEnded(published,reason);if(ready && !stopping) onFailure(reason);};
    const iceServers=call.iceServers.map(s=>({urls:Array.isArray(s.urls)?s.urls:[s.urls],
      username:s.username || "",credential:s.credential || ""}));
    const native=await invoke("prepare_native_screen",{id,...options,iceServers,ended});
    if(!active()) throw Error("La llamada terminó.");
    if (native.textureOnly) {
      const stream = await window.chrome.webview.getTextureStream(id);
      track = stream.getVideoTracks()[0];
      if (!active() || failure || !track) throw Error(failure || "La captura terminó.");
      ready=true;
      return {backend:native.backend,stream,stop,textureOnly:true};
    }
    const params=negotiate(native.offer);
    const result=await request(call,"publish_native_screen",{rtpParameters:params.rtpParameters,dtlsParameters:params.dtlsParameters});
    published=result.id;
    await invoke("connect_native_screen",{id,answer:params.answer(result.transport)});
    const textureStream = await window.chrome.webview.getTextureStream(id);
    track = textureStream.getVideoTracks()[0];
    if(!active() || failure || !track) throw Error(failure || "La captura terminó.");
    const getStats=async()=>{
      const {reports,frames,width,height,health}=await invoke("native_screen_stats",{id});
      const rows=new Map(Object.entries(reports));
      const all=[...rows.values()];
      const outbound=all.find(r=>r.type==="outbound-rtp");
      rows.screenHealth={...health,encoded:frames,width,height};
      if(outbound){
        outbound.timestamp=performance.now();
        Object.assign(outbound,{frameWidth:width,frameHeight:height,framesEncoded:frames,
          codecId:"screen-codec",transportId:"screen-transport"});
        rows.set(outbound.codecId,{mimeType:options.codec});
        const pair=all.find(r=>r.type==="candidate-pair" && r.nominated && r.state==="succeeded");
        rows.set(outbound.transportId,{selectedCandidatePairId:pair?.id});
        for(const r of all) if(r.type?.endsWith("-candidate")) r.address ||= r.ip;
      }
      return rows;
    };
    function observePreview(video) {
      if (stopping || !video) return;
      let intersects = true;
      visibilityChanged = () => {
        if (!stopping) invoke("set_native_preview_visible", {id,visible:intersects && !document.hidden}).catch(()=>{});
      };
      observer = new IntersectionObserver(([entry]) => {
        intersects = entry.isIntersecting;
        visibilityChanged();
      });
      observer.observe(video);
      document.addEventListener("visibilitychange",visibilityChanged);
    }
    ready=true;
    return {backend:native.backend,stream:textureStream,stop,observePreview,
      producer:{id:published,track,getStats,close:stop}};
  } catch(err) {
    await stop();
    if(published && active()) await request(call,"stop",{source:"screen"}).catch(()=>{});
    throw err;
  }
}
