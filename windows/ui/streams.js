import { StreamInspector } from "./stream-stats.js";

const get = id => document.getElementById(id);
const icons = {
  focus:"M3 8V4h4m10 0h4v4m0 8v4h-4M7 20H3v-4 M8 8h8v8H8z",
  expand:"M4 9V4h5m6 0h5v5m0 6v5h-5M9 20H4v-5",
  info:"M12 11v6m0-11v1 M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0",
  hide:"M3 3l18 18 M9 5.5A12 12 0 0 1 12 5c6 0 10 7 10 7a20 20 0 0 1-3 3.5 M6 7.5A20 20 0 0 0 2 12s4 7 10 7a12 12 0 0 0 5-1",
  earlier:"m14 5-7 7 7 7", later:"m10 5 7 7-7 7",
};
function iconButton(action,label,click) {
  const button=document.createElement("button");
  button.type="button"; button.className="stream-action";button.dataset.action=action;
  button.title=label;button.setAttribute("aria-label",label);button.onclick=click;
  const ns="http://www.w3.org/2000/svg", svg=document.createElementNS(ns,"svg"), path=document.createElementNS(ns,"path");
  svg.setAttribute("viewBox","0 0 24 24");svg.setAttribute("aria-hidden","true");
  path.setAttribute("d",icons[action]);svg.append(path);button.append(svg);
  return button;
}

export function streamKey(member,source) { return member + "/" + source; }

export class Streams {
  constructor(call, labels, onSelection, report) {
    this.call=call;this.labels=labels;this.onSelection=onSelection;this.report=report;
    this.hidden=new Set();this.order=[];this.streams=new Map();
    this.placeholders=new Map();
    this.inspector=new StreamInspector();
    this.gallery=get("call-media");
    this.fullGallery=get("expand-gallery");
    this.fullGallery.onclick=()=>this.fullscreen(this.gallery);
    this.exitFull=document.createElement("button");this.exitFull.type="button";
    this.exitFull.className="exit-gallery";this.exitFull.textContent="Salir de pantalla completa";
    this.exitFull.onclick=()=>this.fullscreen(this.gallery);
    this.gallery.prepend(this.exitFull);
    this.wake=()=>{
      clearTimeout(this.hideTimer);this.gallery.classList.remove("controls-asleep");
      if(document.fullscreenElement) this.hideTimer=setTimeout(()=>this.gallery.classList.add("controls-asleep"),2500);
    };
    this.gallery.onpointermove=this.gallery.onpointerdown=this.gallery.onkeydown=this.wake;
    this.gallery.onfullscreenchange=()=>{this.wake();this.layout();};
    // The room view sizes tiles from the stage height. A CSS variable keeps the stage free of
    // containment, which would tie fullscreen sizes and fixed popovers to the stage box.
    this.stageSize=new ResizeObserver(([entry])=>{
      if(entry.contentRect.height>0) this.gallery.style.setProperty("--stage-h",Math.round(entry.contentRect.height)+"px");
    });
    this.stageSize.observe(get("call-stage"));
  }

  update() {
    const call=this.call;
    const catalog=new Map();
    for(const [id,member] of Object.entries(call.members)) {
      const sending=id===call.id;
      for(const [source,producerId] of Object.entries(member.tracks)) {
        const key=streamKey(id,source);
        const media=sending ? call.local.get(source) : call.remote.get(producerId);
        const caption=(sending ? "Vos" : member.username)+" · "+this.labels[source];
        const endpoint=sending ? media?.producer : media?.consumer;
        const isNativeScreen=sending && source==="screen" && Boolean(call.desktop?.producer && endpoint===call.desktop.producer);
        catalog.set(key,{key,source,sending,caption,member,video:source==="camera" || source==="screen",
          endpoint, node:media?.node, transport:isNativeScreen ? null : (sending ? call.send : call.recv)});
      }
    }
    this.streams=catalog;
    for (const s of catalog.values()) {
      if (!s.video) continue;
      const hidden=this.hidden.has(s.key);
      if(s.node) s.node.hidden=hidden;
      if(hidden || (this.placeholders.has(s.key) && !s.node)) this.placeholder(s,hidden);
    }
    for(const [key,tile] of this.placeholders) {
      const s=catalog.get(key);
      if(s && (this.hidden.has(key) || !s.node)) continue;
      const restore=tile.contains(document.activeElement);
      tile.remove();this.placeholders.delete(key);
      if(restore) s?.node?.querySelector('[data-action="hide"]')?.focus({preventScroll:true});
    }
    const belongs=k=>Object.hasOwn(call.members,k.split("/")[0]);
    for(const key of this.hidden) if(!belongs(key)) this.hidden.delete(key);
    this.order=this.order.filter(belongs);
    for(const stream of catalog.values()) {
      if(stream.video && !this.order.includes(stream.key)) this.order.push(stream.key);
    }
    if(this.focus && !belongs(this.focus)) this.focus=undefined;
    this.layout();this.renderList();
    // The overlay follows its stream: it closes with it and returns if the stream is republished shortly after.
    const shown=this.inspector.active;
    if(shown) {
      const s=catalog.get(shown.key);
      if(!s?.endpoint || s.endpoint.closed) {
        this.inspector.stop();
        this.resume={key:shown.key,until:Date.now()+10000};
      } else if(s.endpoint!==shown.endpoint) this.inspector.open(s);
    } else if(this.resume) {
      const s=catalog.get(this.resume.key);
      if(Date.now()>this.resume.until) this.resume=undefined;
      else if(s?.endpoint && !s.endpoint.closed && (!s.video || s.node?.isConnected)) {
        this.resume=undefined;
        this.inspector.open(s);
      }
    }
    this.onUpdate?.();
  }

  // True while one of this participant's videos is on screen, so the video tile stands for them.
  showing(member) {
    for(const s of this.streams.values())
      if(s.video && s.key.startsWith(member+"/") && s.node?.isConnected && !this.hidden.has(s.key)) return true;
    return false;
  }

  placeholder(s,hidden) {
    let tile=this.placeholders.get(s.key);
    if(!tile) {
      tile=document.createElement("figure");
      const key=s.key;
      tile.className="hidden-stream";tile.dataset.stream=key;
      const button=document.createElement("button"), portrait=document.createElement("span");
      const name=document.createElement("strong"), action=document.createElement("span");
      portrait.className="avatar";action.className="restore-label";
      button.type="button";button.dataset.action="show";
      button.onclick=()=>{if(this.hidden.has(key)) this.setVisible(key,true);};
      this.enableReorder(tile,button,key);
      button.append(portrait,name,action);tile.append(button);
      this.gallery.append(tile);this.placeholders.set(s.key,tile);
    }
    const button=tile.firstElementChild, [portrait,name,action]=button.children;
    const display=s.member.name || s.member.username;
    if(name.textContent!==display || tile.dataset.photoRef!==(s.member.avatar || "")) {
      name.textContent=display;tile.dataset.photoRef=s.member.avatar || "";
      avatar(portrait,display,s.member.avatar);
    }
    const label=s.sending ? "Ver mi vista previa" : s.source==="camera" ? "Ver cámara" : "Ver pantalla";
    action.textContent=hidden ? label : "Conectando…";
    button.setAttribute("aria-label",label+" · "+display+" · "+this.labels[s.source]);
    button.setAttribute("aria-busy",String(!hidden));
  }

  visible() {
    return this.order.map(key=>this.streams.get(key)).filter(s=>s?.node?.isConnected && !this.hidden.has(s.key));
  }
  layout() {
    const visible=this.order.map(k=>({key:k,node:this.placeholders.get(k) || this.streams.get(k)?.node,caption:this.streams.get(k)?.caption || ""})).filter(s=>s.node?.isConnected);
    const focused=visible.length>1 && visible.some(s=>s.key===this.focus && !this.placeholders.has(s.key));
    this.gallery.classList.toggle("focused",focused);
    if(!visible.length && document.fullscreenElement===this.gallery) document.exitFullscreen().catch(()=>{});
    this.fullGallery.hidden=!visible.length || !document.fullscreenEnabled;
    const galleryLabel=document.fullscreenElement===this.gallery ? "Salir de pantalla completa" : "Galería en pantalla completa";
    this.fullGallery.title=galleryLabel;this.fullGallery.setAttribute("aria-label",galleryLabel);
    for(const [index,s] of visible.entries()) {
      const main=focused && s.key===this.focus;
      s.node.classList.toggle("featured",main);
      s.node.style.order=String(main?-1:index);
      const focus=s.node.querySelector('[data-action="focus"]');
      focus?.setAttribute("aria-pressed",String(main));
      if(focus) {
        focus.title=main ? "Volver a la cuadrícula" : "Destacar " + s.caption;
        focus.setAttribute("aria-label",focus.title);
      }
    }
  }

  async fullscreen(node) {
    try {
      if(document.fullscreenElement===node) await document.exitFullscreen();
      else await node.requestFullscreen();
    } catch (e) {this.report("No se pudo abrir la pantalla completa. " + e.message);}
  }
  reorder(from,to) {
    const a=this.order.indexOf(from), b=this.order.indexOf(to);
    if(a<0 || b<0 || a===b) return;
    this.order.splice(a,1);this.order.splice(b,0,from);
    this.layout();this.renderList();
  }
  enableReorder(figure,title,key) {
    title.draggable=true;
    title.ondragstart=e=>{e.dataTransfer.setData("application/x-privatechat-stream",key);e.dataTransfer.effectAllowed="move";};
    figure.ondragover=e=>{if(e.dataTransfer.types.includes("application/x-privatechat-stream"))e.preventDefault();};
    figure.ondrop=e=>{const from=e.dataTransfer.getData("application/x-privatechat-stream");if(from){e.preventDefault();this.reorder(from,key);}};
  }
  decorate(figure,key,caption) {
    figure.dataset.stream=key;
    const bar=figure.querySelector("figcaption");
    const title=document.createElement("span");title.className="stream-name";title.textContent=caption;title.title="Arrastrar para reordenar · "+caption;
    this.enableReorder(figure,title,key);
    const spotlight=()=>{
      this.focus=this.focus===key ? undefined:key;
      if(this.focus) get("streams-panel").open=false;
      this.layout();
    };
    const pin=iconButton("focus","Destacar "+caption,spotlight);
    bar.replaceChildren(title,pin,iconButton("info","Información de "+caption,()=>this.inspect(key)));
    const own = key.startsWith(this.call.id+"/");
    const person = !own && this.personMenu?.(key.slice(0,key.lastIndexOf("/")));
    if(person) bar.insertBefore(person,pin);
    const hide = iconButton("hide",own ? "Ocultar mi vista previa" : "Dejar de ver "+caption,()=>this.setVisible(key,false));
    bar.append(hide);
    // A click spotlights the video; the short delay lets a double click go fullscreen without flicker.
    const video=figure.querySelector("video");
    let click;
    video.onclick=()=>{
      clearTimeout(click);
      if(video.paused && video.srcObject?.active) video.play().catch(()=>{});
      if(this.visible().length+this.placeholders.size>1) click=setTimeout(()=>{
        if(figure.isConnected && !figure.hidden && !document.fullscreenElement) spotlight();
      },220);
    };
    if(document.fullscreenEnabled) {
      bar.append(iconButton("expand","Pantalla completa · "+caption,()=>this.fullscreen(figure)));
      video.ondblclick=()=>{clearTimeout(click);this.fullscreen(figure);};
    }
  }
  inspect(key) {
    const s=this.streams.get(key);
    this.resume=undefined;
    if(this.inspector.active?.key===key) this.inspector.stop();
    else if(s?.endpoint && !s.endpoint.closed) this.inspector.open(s);
  }

  setVisible(key, visible) {
    if (visible) this.hidden.delete(key);
    else {
      this.hidden.add(key);
      if (document.fullscreenElement === this.streams.get(key)?.node)
        document.exitFullscreen().catch(()=>{});
      if (this.inspector.active?.key === key) this.inspector.stop();
      this.resume = undefined;
    }
    this.onSelection();
    this.update();
    if(!visible) this.placeholders.get(key)?.querySelector("button")?.focus({preventScroll:true});
  }

  renderList() {
    const list=get("stream-list"), current=document.activeElement;
    const restore=list.contains(current) ? [current.closest("li")?.dataset.stream,current.dataset.action] : null;
    const visible=this.visible(), nodes=[];
    const entries=[...this.order.map(key=>this.streams.get(key)).filter(Boolean), ...[...this.streams.values()].filter(s=>!s.video)];
    for(const s of entries) {
      const row=document.createElement("li");row.dataset.stream=s.key;
      const label=document.createElement("label");label.textContent=s.caption;
      if(s.video) {
        const check=document.createElement("input");check.type="checkbox";check.dataset.action="receive";
        check.checked=!this.hidden.has(s.key);check.setAttribute("aria-label",(s.sending ? "Mostrar vista previa de " : "Recibir ")+s.caption);
        check.onchange=()=>this.setVisible(s.key,check.checked);
        label.prepend(check);
      }
      row.append(label);
      const position=visible.findIndex(v=>v.key===s.key);
      if(position>=0 && visible.length>1) {
        for(const [offset,action,title] of [[-1,"earlier","Adelantar"],[1,"later","Retrasar"]]){
          const target=visible[position+offset];
          const b=iconButton(action,title+" "+s.caption,()=>this.reorder(s.key,target.key));b.disabled=!target;row.append(b);
        }
      }
      const info=iconButton("info","Información de "+s.caption,()=>this.inspect(s.key));
      info.disabled=!s.endpoint || this.hidden.has(s.key);row.append(info);nodes.push(row);
    }
    list.replaceChildren(...nodes);
    get("stream-empty").hidden=nodes.length>0;
    if(restore) {
      const row=nodes.find(r=>r.dataset.stream===restore[0]);
      const control=[...row?.querySelectorAll("[data-action]") || []].find(b=>b.dataset.action===restore[1]);
      if(control && !control.disabled) control.focus({preventScroll:true});
    }
  }
  close() {
    if(document.fullscreenElement && (document.fullscreenElement===this.gallery || this.gallery.contains(document.fullscreenElement))) document.exitFullscreen().catch(()=>{});
    clearTimeout(this.hideTimer);this.gallery.classList.remove("controls-asleep");
    this.gallery.onpointermove=this.gallery.onpointerdown=this.gallery.onkeydown=null;
    this.inspector.dispose();
    this.stageSize.disconnect();this.gallery.style.removeProperty("--stage-h");
    for(const tile of this.placeholders.values()) tile.remove();
    this.placeholders.clear();
    this.exitFull.remove();
    this.gallery.classList.remove("focused");
    this.gallery.onfullscreenchange=null;this.fullGallery.onclick=null;this.fullGallery.hidden=true;
    get("stream-list").replaceChildren();get("streams-panel").open=false;
  }
}
