export function createVoiceDirectory({rooms, identity, avatar, send, leave, activeRoom, isLocalMuted = () => false, setLocalMuted = () => {}}) {
  const menu = document.getElementById("voice-actions");
  let anchor, dragged, target, recentlyMoved;
  let speakingRoom, speakers = new Set();
  const reducedMotion = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  function activity(roomId, accounts) {
    if (speakingRoom === roomId && speakers.size === accounts.size && [...accounts].every(id => speakers.has(id))) return;
    const previous = rooms.get(speakingRoom);
    if (previous && speakingRoom !== roomId) {
      for (const button of previous.peopleList?.querySelectorAll(".is-speaking") || []) button.classList.remove("is-speaking");
    }
    speakingRoom = roomId;
    speakers = accounts;
    for (const button of rooms.get(roomId)?.peopleList?.querySelectorAll(".voice-person") || []) {
      button.classList.toggle("is-speaking", speakers.has(button.dataset.account));
    }
  }

  function close(restoreFocus = false) {
    menu.hidden = true;
    if (restoreFocus && anchor?.isConnected) anchor.focus();
    anchor = undefined;
  }

  function canModerate(person) {
    const me = identity();
    return me.online && me.account !== person.account && me.rank > person.rank;
  }

  function moveAllowed(source, destination, person) {
    return source !== destination && destination?.voice_channel && canModerate(person);
  }

  function moderate(room, person, operation, destination) {
    if (!canModerate(person) || !room.people?.some(p => p.account === person.account)) return;
    send({type:"moderate_voice", room:room.id, account:person.account, operation, destination});
  }

  function action(text, run, operation) {
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = text;
    if (operation) button.dataset.operation = operation;
    button.onclick = () => { close(true); run(); };
    menu.append(button);
    return button;
  }

  function open(button, room, person, x, y) {
    close();
    if (!identity().online) return;
    const self = identity().account === person.account;
    if (self && activeRoom() !== room.id) return;
    anchor = button;
    menu.replaceChildren();
    const title = document.createElement("strong");
    title.textContent = person.name || person.username;
    menu.append(title);
    if (self) action("Salir de la llamada", leave);
    else {
      action("Mensaje privado", () => send({type:"private_chat", username:person.username}));
      const localMuted = Boolean(isLocalMuted(person.account));
      action(
        localMuted ? "Activar audio para mí" : "Silenciar solo para mí",
        () => setLocalMuted(person.account, !localMuted),
        "local-mute",
      );
    }
    if (canModerate(person)) {
      const op = person.muted ? "unmute" : "mute";
      action(person.muted ? "Permitir audio" : "Silenciar", () => moderate(room,person,op),op);
      const destinations = [...rooms.values()].filter(r => moveAllowed(room,r,person));
      if (destinations.length) {
        const select = document.createElement("select");
        select.setAttribute("aria-label","Sala de destino");
        for (const r of destinations) select.add(new Option(r.name,r.id));
        menu.append(select);
        action("Mover a la sala elegida", () => moderate(room,person,"move",Number(select.value)),"move");
      }
      action("Desconectar", () => moderate(room,person,"disconnect"),"disconnect");
      action("Expulsar de la llamada", () => moderate(room,person,"kick"),"kick");
    }
    menu.hidden = false;
    const bounds = menu.getBoundingClientRect();
    menu.style.left = Math.max(6,Math.min(x,innerWidth-bounds.width-6))+"px";
    menu.style.top = Math.max(6,Math.min(y,innerHeight-bounds.height-6))+"px";
    menu.querySelector("button").focus({preventScroll:true});
  }

  function createGhost(button, person) {
    const ghost = document.createElement("div");
    ghost.className = "voice-drag-ghost";
    ghost.setAttribute("aria-hidden", "true");
    const face = button.querySelector(".avatar")?.cloneNode(true);
    if (face) ghost.append(face);
    const label = document.createElement("span");
    label.className = "voice-drag-name";
    label.textContent = person.name || person.username;
    const badge = document.createElement("span");
    badge.className = "voice-drag-dest";
    badge.hidden = true;
    ghost.append(label, badge);
    document.body.append(ghost);
    return { ghost, badge };
  }

  function positionGhost(state, x, y) {
    if (!state?.ghost) return;
    const dx = x - (state.lastX ?? x);
    state.lastX = x;
    const tilt = Math.max(-3.5, Math.min(3.5, dx * 0.22));
    state.ghost.style.transform = `translate3d(${Math.round(x - state.grabX)}px, ${Math.round(y - state.grabY)}px, 0) rotate(${tilt.toFixed(2)}deg)`;
  }

  function setDropHints(active) {
    document.body.classList.toggle("is-voice-dragging", active);
    for (const branch of document.querySelectorAll("#voice-rooms .voice-branch")) {
      const allowed = active && dragged && moveAllowed(dragged.room, rooms.get(Number(branch.dataset.room)), dragged.person);
      branch.classList.toggle("voice-drop-ready", Boolean(allowed));
    }
  }

  function releaseGhost(state, dropTarget) {
    if (!state?.ghost) return;
    const ghost = state.ghost;
    state.ghost = undefined;
    const targetEl = dropTarget instanceof Element ? dropTarget : null;
    if (reducedMotion() || !ghost.isConnected) {
      ghost.remove();
      return;
    }
    const anchorNode = targetEl?.querySelector(".voice-branch-heading") || (state.button?.isConnected ? state.button : null);
    ghost.classList.add(targetEl ? "is-dropping" : "is-returning");
    if (anchorNode) {
      const rect = anchorNode.getBoundingClientRect();
      const tx = Math.round(rect.left + (targetEl ? 12 : 0));
      const ty = Math.round(rect.top + Math.max(0, (rect.height - ghost.offsetHeight) / 2));
      ghost.style.transform = `translate3d(${tx}px, ${ty}px, 0) scale(${targetEl ? 0.88 : 0.96})`;
    }
    const cleanup = () => ghost.remove();
    ghost.addEventListener("transitionend", cleanup, { once: true });
    setTimeout(cleanup, 260);
  }

  function endDrag(dropTarget = null) {
    const state = dragged;
    dragged = undefined;
    state?.button?.classList.remove("is-dragging");
    setDropHints(false);
    target?.classList.remove("voice-target");
    target = undefined;
    releaseGhost(state, dropTarget);
  }

  function speaker(room, person) {
    const li = document.createElement("li");
    const button = document.createElement("button");
    button.type = "button";
    button.className = "voice-person";
    button.dataset.account = person.account;
    button.classList.toggle("is-speaking", room.id === speakingRoom && speakers.has(String(person.account)));
    button.dataset.movable = String(canModerate(person));
    const self = person.account === identity().account;
    const localMuted = !self && Boolean(isLocalMuted(person.account));
    button.dataset.localMuted = String(localMuted);
    const name = person.name || person.username;
    button.title = "@" + person.username + (person.muted ? " · Silenciado" : "") + (localMuted ? " · Silenciado solo para vos" : "");
    const icon = document.createElement("span"), label = document.createElement("span");
    icon.className = "avatar";
    avatar(icon,name,person.avatar);
    label.className = "voice-person-name";
    label.textContent = name;
    button.append(icon,label);
    if (person.muted) {
      const muted = document.createElement("small");
      muted.textContent = "Silenciado";
      button.append(muted);
    } else if (localMuted) {
      const muted = document.createElement("small");
      muted.className = "local-muted";
      muted.textContent = "Sin audio";
      button.append(muted);
    }
    if (person.account !== identity().account || activeRoom() === room.id) {
      button.setAttribute("aria-haspopup","dialog");
    }
    const atButton = () => {
      const rect = button.getBoundingClientRect();
      open(button,room,person,rect.left,rect.bottom);
    };
    let moved = false;
    button.onclick = event => {
      if (!moved || event.detail === 0) atButton();
      moved = false;
    };
    button.oncontextmenu = event => {
      event.preventDefault();
      if (event.clientX || event.clientY) open(button,room,person,event.clientX,event.clientY);
      else atButton();
    };
    button.ondragstart = event => event.preventDefault();
    button.onpointerdown = event => {
      moved = false;
      if (event.pointerType !== "mouse" || event.button !== 0 || !event.isPrimary || !canModerate(person)) return;
      endDrag();
      const rect = button.getBoundingClientRect();
      dragged = {
        room,
        person,
        button,
        id: event.pointerId,
        x: event.clientX,
        y: event.clientY,
        lastX: event.clientX,
        grabX: Math.max(12, Math.min(rect.width - 12, event.clientX - rect.left)),
        grabY: Math.max(8, Math.min(rect.height - 8, event.clientY - rect.top)),
        start() { moved = true; },
      };
    };
    if (recentlyMoved && recentlyMoved.roomId === room.id && recentlyMoved.account === person.account && Date.now() < recentlyMoved.until) {
      button.classList.add("voice-arrived");
      recentlyMoved = undefined;
    }
    li.append(button);
    return li;
  }

  function render(room) {
    if (!room.peopleList) return;
    if (anchor && room.peopleList.contains(anchor)) close();
    if (dragged?.room === room) endDrag();
    const people = [...(room.people || [])].sort((a,b)=>(a.name || a.username).localeCompare(b.name || b.username,"es"));
    room.peopleList.replaceChildren(...people.map(p => speaker(room,p)));
    room.peopleList.hidden = !!room.folded || people.length === 0;
    room.fold.hidden = people.length === 0;
    room.fold.setAttribute("aria-expanded",String(!room.peopleList.hidden));
    room.fold.setAttribute("aria-label",(room.folded ? "Mostrar" : "Ocultar")+" participantes de "+room.name);
    room.fold.textContent = room.folded ? "▸" : "▾";
  }

  function mount(room, button) {
    const tree = document.createElement("div"), line = document.createElement("div");
    tree.className = "voice-branch";tree.dataset.room=room.id;
    line.className = "voice-branch-heading";
    room.fold = document.createElement("button");
    room.fold.type = "button";room.fold.className = "voice-fold";
    room.peopleList = document.createElement("ul");
    room.peopleList.className = "voice-people";room.peopleList.id = "voice-people-"+room.id;
    room.peopleList.setAttribute("aria-label","Participantes de "+room.name);
    room.fold.setAttribute("aria-controls",room.peopleList.id);
    room.fold.onclick = () => {room.folded = !room.folded;render(room);};
    line.append(button,room.fold);tree.append(line,room.peopleList);
    render(room);
    return tree;
  }

  function destinationAt(event) {
    const tree = document.elementFromPoint(event.clientX,event.clientY)?.closest(".voice-branch");
    return tree && moveAllowed(dragged.room,rooms.get(Number(tree.dataset.room)),dragged.person) ? tree : undefined;
  }

  document.addEventListener("pointermove",event => {
    if (!dragged || dragged.id !== event.pointerId) return;
    if (!(event.buttons & 1)) {endDrag();return;}
    if (!dragged.moving) {
      if (Math.hypot(event.clientX-dragged.x,event.clientY-dragged.y) < 5) return;
      dragged.moving = true;
      dragged.start();
      close();
      dragged.button.classList.add("is-dragging");
      const { ghost, badge } = createGhost(dragged.button, dragged.person);
      dragged.ghost = ghost;
      dragged.badge = badge;
      positionGhost(dragged, event.clientX, event.clientY);
      setDropHints(true);
      requestAnimationFrame(() => ghost.classList.add("is-active"));
    } else {
      positionGhost(dragged, event.clientX, event.clientY);
    }
    const next = destinationAt(event);
    if (next === target) return;
    target?.classList.remove("voice-target");
    target = next;
    target?.classList.add("voice-target");
    if (dragged.ghost && dragged.badge) {
      const destRoom = target && rooms.get(Number(target.dataset.room));
      dragged.ghost.classList.toggle("over-target", Boolean(destRoom));
      dragged.badge.hidden = !destRoom;
      dragged.badge.textContent = destRoom ? "→ " + destRoom.name : "";
    }
  });
  document.addEventListener("pointerup",event => {
    if (!dragged || dragged.id !== event.pointerId) return;
    const {room,person,moving} = dragged;
    const next = moving && destinationAt(event);
    if (next) {
      const destId = Number(next.dataset.room);
      recentlyMoved = { account: person.account, roomId: destId, until: Date.now() + 2500 };
      next.classList.remove("voice-dropped");
      void next.offsetWidth;
      next.classList.add("voice-dropped");
      setTimeout(() => next.classList.remove("voice-dropped"), 460);
      endDrag(next);
      moderate(room,person,"move",destId);
    } else {
      endDrag();
    }
  });
  document.addEventListener("pointercancel",event => {if (dragged?.id === event.pointerId) endDrag();});
  window.addEventListener("blur",()=>endDrag());
  document.addEventListener("pointerdown",e=>{if(!menu.hidden && !menu.contains(e.target)) close();});
  document.addEventListener("focusin",e=>{if(!menu.hidden && !menu.contains(e.target) && e.target!==anchor) close();});
  menu.addEventListener("keydown",e=>{if(e.key==="Escape"){e.stopPropagation();close(true);}});
  document.addEventListener("keydown",e=>{if(e.key==="Escape" && dragged) endDrag();});
  window.addEventListener("resize",()=>close());
  document.getElementById("sidebar").addEventListener("scroll",()=>close(),true);
  return {mount, render, activity, reset(){recentlyMoved=undefined;close();endDrag();}};
}
