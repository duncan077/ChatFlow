const number = new Intl.NumberFormat("es-AR", {maximumFractionDigits:1});
const format = (value, unit = "") => Number.isFinite(value) ? number.format(value) + unit : "—";

function candidate(info) {
  if (!info) return "—";
  const types = {host:"local", srflx:"pública (STUN)", prflx:"reflexiva", relay:"retransmisión (TURN)"};
  const address = info.address || info.ip;
  const endpoint = address && info.port ? (address.includes(":") ? "[" + address + "]" : address) + ":" + info.port : address;
  return [types[info.candidateType] || info.candidateType, endpoint, info.relayProtocol].filter(Boolean).join(" · ") || "—";
}

export function sampleStream(report, network, sending, previous) {
  const lookup = id => report.get(id) || network?.get(id);
  const direction = sending ? "outbound-rtp" : "inbound-rtp";
  const rtp = [...report.values()].find(row => row.type === direction &&
    !/\/(rtx|red|ulpfec|flexfec)/i.test(lookup(row.codecId)?.mimeType || ""));
  if (!rtp) return null;
  const codec = lookup(rtp.codecId);
  const remote = sending && (lookup(rtp.remoteId) || [...report.values()].find(r=>r.type==="remote-inbound-rtp" && r.localId===rtp.id));
  const transport = network?.get(rtp.transportId) || report.get(rtp.transportId);
  const pair = lookup(transport?.selectedCandidatePairId);
  const localICE = lookup(pair?.localCandidateId), serverICE = lookup(pair?.remoteCandidateId);
  const bytes = sending ? rtp.bytesSent : rtp.bytesReceived;
  const packets = sending ? rtp.packetsSent : rtp.packetsReceived;
  const loss = sending ? remote?.packetsLost : rtp.packetsLost;
  const frames = sending ? rtp.framesEncoded : rtp.framesDecoded;
  const snapshot = {id:rtp.id, ssrc:rtp.ssrc, timestamp:rtp.timestamp, bytes, packets, loss, frames,
    bufferDelay:rtp.jitterBufferDelay, emitted:rtp.jitterBufferEmittedCount};
  const elapsed = previous?.id === rtp.id && previous.ssrc === rtp.ssrc ? rtp.timestamp - previous.timestamp : 0;
  const rate = (field, scale) => elapsed > 0 && snapshot[field] >= previous[field]
    ? (snapshot[field] - previous[field]) * scale / elapsed : undefined;
  const deltaLost = elapsed > 0 ? loss - previous.loss : NaN;
  const expected = elapsed > 0 ? packets - previous.packets + deltaLost : NaN;
  const lossRate = sending ? remote?.fractionLost * 100 : expected > 0 && deltaLost >= 0 ? deltaLost * 100 / expected : NaN;
  const rows = [
    ["Códec", codec?.mimeType || "—"],
    ["Bitrate", format(rate("bytes",8)," kb/s")],
    [sending ? "Paquetes enviados" : "Paquetes recibidos",format(packets)],
    ["Paquetes perdidos",format(loss)],
    ["Pérdida reciente",format(lossRate," %")],
    ["Jitter",format((sending ? remote?.jitter : rtp.jitter)*1000," ms")],
    ["Ida y vuelta (RTT)",format((pair?.currentRoundTripTime ?? remote?.roundTripTime)*1000," ms")],
    ["Transporte ICE", localICE?.protocol?.toUpperCase() || serverICE?.protocol?.toUpperCase() || "—"],
    ["Ruta · este dispositivo",candidate(localICE)],
    ["Ruta · servidor de llamadas",candidate(serverICE)],
  ];
  if ((rtp.kind || rtp.mediaType) === "video") {
    rows.splice(1,0,["Resolución",rtp.frameWidth && rtp.frameHeight ? rtp.frameWidth+" × "+rtp.frameHeight : "—"],
      ["Fotogramas",format(rtp.framesPerSecond ?? rate("frames",1000)," fps")]);
    if (!sending) {
      const emitted = elapsed > 0 ? snapshot.emitted - previous.emitted : 0;
      rows.push(["Congelamientos",format(rtp.freezeCount)],
        ["Tiempo congelado",format(rtp.totalFreezesDuration," s")],
        ["Espera en el receptor",format(emitted > 0 ? 1000*(snapshot.bufferDelay-previous.bufferDelay)/emitted : undefined," ms")]);
    }
  }
  return {rows,snapshot};
}

// Rows shown while the overlay is collapsed; the rest appear with "Mostrar todos los datos".
const essential = new Set(["Códec","Resolución","Fotogramas","Bitrate","Pérdida reciente","Ida y vuelta (RTT)"]);

// Live statistics drawn over the video they describe. Streams without a tile
// (audio) show the same panel inside the call panel.
export class StreamInspector {
  constructor() {
    this.panel=document.getElementById("stream-info");
    this.home=this.panel.parentElement;
    this.before=this.panel.nextElementSibling;
    this.readings=document.getElementById("stream-readings");
    this.more=this.panel.querySelector('[data-action="details"]');
    this.panel.querySelector('[data-action="close"]').onclick=()=>this.stop();
    this.more.onclick=()=>this.expand(!this.panel.classList.contains("expanded"));
    this.panel.onkeydown=e=>{if(e.key==="Escape"){e.preventDefault();this.stop();}};
  }
  expand(all) {
    const label=all ? "Mostrar solo lo esencial" : "Mostrar todos los datos";
    this.panel.classList.toggle("expanded",all);
    this.more.setAttribute("aria-pressed",String(all));
    this.more.setAttribute("aria-label",label);this.more.title=label;
  }
  dispose() { this.stop(); }
  stop() {
    this.active=undefined;
    clearTimeout(this.timer);
    this.panel.hidden=true;
    if(this.panel.parentElement!==this.home) this.home.insertBefore(this.panel,this.before);
  }
  open(stream) {
    this.stop();
    const active={endpoint:stream.endpoint,key:stream.key};
    this.active=active;
    const content=this.readings;
    document.getElementById("stream-info-title").textContent=stream.caption;
    document.getElementById("stream-direction").textContent=stream.sending ? "Envío al servidor" : "Recepción desde el servidor";
    content.textContent="Leyendo estadísticas…";
    if(stream.video && stream.node?.isConnected) stream.node.append(this.panel);
    this.panel.hidden=false;
    let previous;
    const refresh=async()=>{
      try {
        const report=await stream.endpoint.getStats();
        const rtp=[...report.values()].find(row=>row.type===(stream.sending?"outbound-rtp":"inbound-rtp"));
        const pair=report.get(report.get(rtp?.transportId)?.selectedCandidatePairId);
        const network=stream.transport && rtp && (!pair || !report.has(pair.localCandidateId) || !report.has(pair.remoteCandidateId))
          ? await stream.transport.getStats() : undefined;
        if(this.active!==active) return;
        const data=sampleStream(report,network,stream.sending,previous);
        if(data) {
          previous=data.snapshot;
          const fields=document.createDocumentFragment();
          for(const [name,value] of data.rows) {
            const dt=document.createElement("dt"),dd=document.createElement("dd");
            dt.textContent=name;dd.textContent=value;
            if(!essential.has(name)) dt.className=dd.className="extra";
            fields.append(dt,dd);
          }
          content.replaceChildren(fields);
        } else content.textContent="Esperando datos de la transmisión…";
      } catch {
        if(this.active===active) content.textContent="Estadísticas no disponibles.";
      }
      if(this.active===active) this.timer=setTimeout(refresh,1000);
    };
    refresh();
  }
}
