import { encode, decode } from "@msgpack/msgpack";

// ArkWeb and mobile browsers use the same binary wire format as the Rust desktop client.
window.PrivateChatMobile = true;
window.PrivateChatVersion = typeof __APP_VERSION__ === "string" ? __APP_VERSION__ : "0.1.0";
let socket;
// Browsers hide WebSocket pings, so a silent path is detected with an application ping.
const PING_EVERY = 25000, SILENCE_LIMIT = 70000;
class Channel {
  onmessage() {}
}
async function invoke(method, options = {}) {
  if (method === "disconnect") {
    const previous = socket;
    socket = undefined;
    previous?.close();
    return;
  }
  if (method === "command") {
    if (socket?.readyState !== WebSocket.OPEN) throw new Error("Sin conexión.");
    socket.send(encode(options.command, { ignoreUndefined: true }));
    return;
  }
  if (method !== "connect") throw new Error("Operación no disponible.");
  const url = new URL(options.address);
  if (
    url.protocol !== "wss:" &&
    !(url.protocol === "ws:" && ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname))
  )
    throw new Error("Usá wss:// para conectar con el servidor.");
  let authBytes = encode(
    options.token
      ? { type: "resume_session", username: options.username, token: options.token }
      : {
          type: options.register ? "register" : "login",
          username: options.username,
          password: options.password,
        },
  );
  const events = options.events;
  const previous = socket;
  socket = undefined;
  previous?.close();
  const ws = new WebSocket(url);
  ws.binaryType = "arraybuffer";
  socket = ws;
  let heard = Date.now(), greeted = false, pinging = false, opened = false;
  const watchdog = setInterval(() => {
    // Without ping support a quiet room is silent too, so only the sign-in wait is bounded.
    if (Date.now() - heard > SILENCE_LIMIT && (pinging || !greeted)) ws.close();
    else if (pinging && ws.readyState === WebSocket.OPEN) ws.send(encode({ type: "ping" }));
  }, PING_EVERY);
  await new Promise((resolve, reject) => {
    const cleanup = () => {
      clearTimeout(timer);
      clearInterval(watchdog);
      authBytes = null;
      ws.onopen = null;
      if (socket === ws) socket = undefined;
    };
    const timer = setTimeout(() => {
      cleanup();
      ws.close();
      reject(new Error("El servidor tardó demasiado en responder."));
    }, 10000);
    ws.onopen = () => {
      opened = true;
      clearTimeout(timer);
      const payload = authBytes;
      authBytes = null;
      ws.onopen = null;
      if (payload) ws.send(payload);
      resolve();
    };
    ws.onerror = () => {
      cleanup();
      reject(new Error("No se pudo conectar al servidor."));
    };
    ws.onclose = () => {
      cleanup();
      reject(new Error("Se cerró la conexión."));
      if (opened) events.onmessage({ type: "disconnected" });
    };
    ws.onmessage = (e) => {
      heard = Date.now();
      try {
        const event = decode(new Uint8Array(e.data));
        if (event.type === "pong") return;
        // Older servers close the connection on commands they do not know.
        if (event.type === "ready") {
          greeted = true;
          pinging = event.ping === true;
        }
        events.onmessage(event);
      } catch {
        ws.close();
      }
    };
  });
}
window.PrivateChatTransport = { invoke, Channel };
if (location.protocol === "https:")
  document.getElementById("address").value = "wss://" + location.host + "/v1/chat";
