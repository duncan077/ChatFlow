import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import { createInterface } from "node:readline";
const require = createRequire(new URL("../windows/package.json", import.meta.url));
const { encode, decode } = require("@msgpack/msgpack");
const server = spawn(resolve(process.argv[2], "privatechat-server.exe"), [], {
  env: {
    ...process.env,
    PRIVATECHAT_DATABASE_URL: process.env.PRIVATECHAT_TEST_DATABASE_URL,
    PRIVATECHAT_BIND: "127.0.0.1:0",
  },
  windowsHide: true,
  stdio: ["ignore", "pipe", "inherit"],
});
const sockets = [];
try {
  const [line] = await once(createInterface({ input: server.stdout }), "line");
  const url = "ws://" + line.split(" ").at(-1) + "/v1/chat";
  const suffix = crypto.randomUUID().slice(0, 8);
  async function client(name, register = true, password = "test-chat-features") {
    const ws = new WebSocket(url);
    ws.binaryType = "arraybuffer";
    sockets.push(ws);
    const events = [];
    let wake;
    ws.onmessage = (e) => {
      events.push(decode(new Uint8Array(e.data)));
      wake?.();
    };
    await once(ws, "open");
    const send = (data) => ws.send(encode(data));
    async function next(type, predicate = () => true) {
      const end = Date.now() + 8000;
      while (Date.now() < end) {
        const i = events.findIndex((e) => e.type === type && predicate(e));
        if (i >= 0) return events.splice(i, 1)[0];
        await new Promise((done) => {
          const timer = setTimeout(done, 100);
          wake = () => {
            clearTimeout(timer);
            done();
          };
        });
      }
      throw Error("Missing " + type + "; received " + JSON.stringify(events).slice(0, 500));
    }
    send({ type: register ? "register" : "login", username: name, password });
    const ready = await next("ready");
    return { send, next, ready, ws };
  }
  const a = await client("a" + suffix),
    b = await client("b" + suffix),
    c = await client("c" + suffix);
  const voice = a.ready.rooms.find(r => r.voice_channel);
  assert.ok(voice);
  a.send({type:"send",room:voice.id,body:"prueba",request_id:crypto.randomUUID()});
  assert.match((await a.next("error")).detail,/texto/);
  a.send({type:"call",room:a.ready.rooms.find(r=>!r.voice_channel).id,session:crypto.randomUUID(),request:1,action:{name:"join"}});
  assert.match((await a.next("call_result")).error,/voz/);
  const second = await client("a"+suffix,false);
  a.send({type:"set_friend",username:b.ready.username,added:true});
  await second.next("friends_changed");
  second.send({type:"friends"});
  assert.equal((await second.next("friends")).friends[0][0], b.ready.username);
  a.send({type:"set_friend",username:b.ready.username,added:false});
  await second.next("friends_changed");
  second.send({type:"friends"});
  assert.deepEqual((await second.next("friends")).friends,[]);
  const connecting = client(a.ready.username, false);
  a.send({ type: "private_chat", username: "b" + suffix });
  const room = (await a.next("room_added")).info.id;
  assert.equal((await b.next("room_added")).info.name, "a" + suffix);
  const device = await connecting;
  if (!device.ready.rooms.some(r => r.id === room)) {
    await device.next("room_added", e => e.info.id === room);
  }
  b.send({ type: "private_chat", username: a.ready.username });
  assert.equal((await b.next("room_added", e => e.select)).info.id, room);
  c.send({ type: "history", room });
  assert.match((await c.next("error")).detail, /acceso/);
  a.send({ type: "send", room, body: "Mensaje @b" + suffix, request_id: crypto.randomUUID() });
  const first = (await b.next("message")).message;
  assert.equal((await device.next("message", e => e.message.room === room)).message.id, first.id);
  b.send({type:"read",room,through:first.id});
  assert.equal((await a.next("peer_read",e=>e.account===b.ready.account)).through,first.id);
  const reconnected = await client(a.ready.username,false);
  assert.equal(reconnected.ready.rooms.find(r=>r.id===room).peer_read,first.id);
  assert(reconnected.ready.rooms.filter(r=>!r.private_chat).every(r=>r.peer_read==null));
  b.send({ type: "typing", room });
  assert.equal((await a.next("typing")).account, b.ready.account);
  b.send({ type: "send", room, request_id: crypto.randomUUID(), reply_to: first.id, body: "Respuesta" });
  assert.equal((await a.next("message", (e) => e.message.reply_to === first.id)).message.body, "Respuesta");
  b.send({ type: "edit", room, message: first.id, body: "ajeno" });
  await b.next("error");
  a.send({ type: "edit", room, message: first.id, body: "texto editado" });
  assert.equal((await b.next("changed")).message.edited, true);
  b.send({ type: "react", room, message: first.id, emoji: "🎉", enabled: true });
  const reaction = await a.next("changed", (e) => e.message.reactions);
  assert.deepEqual(JSON.parse(reaction.message.reactions), [[b.ready.account, "🎉"]]);
  b.send({ type: "search", room, query: "editado" });
  assert.equal((await b.next("search_results")).messages[0].id, first.id);
  const publicRoom=b.ready.rooms[0].id;
  b.send({type:"search",room:publicRoom,all:true,query:"editado"});
  assert((await b.next("search_results")).messages.some(m=>m.id===first.id));
  c.send({type:"search",room:publicRoom,all:true,query:"editado"});
  assert(!(await c.next("search_results")).messages.some(m=>m.id===first.id));
  b.send({type:"around",room,message:first.id});
  assert((await b.next("around")).messages.some(m=>m.id===first.id));
  const chunkSize=192*1024;
  const contents=Buffer.alloc(process.env.PRIVATECHAT_TEST_LARGE_FILE ? 50*1024*1024 : chunkSize+17);
  for(let i=0;i<contents.length;i+=65536)crypto.getRandomValues(contents.subarray(i,i+65536));
  const transfer = crypto.randomUUID();
  for (let offset = 0; offset < contents.length; offset += chunkSize) {
    const part = contents.subarray(offset, offset + chunkSize);
    a.send({ type: "upload", room, offset, transfer, chunk: part.toString("base64") });
    assert.equal((await a.next("uploaded")).offset, offset + part.length);
  }
  a.send({ type: "attach", room, request_id: transfer, size: contents.length, name: "prueba.bin", body: "" });
  const file = (await b.next("message", (e) => e.message.filename === "prueba.bin")).message;
  const batchId=crypto.randomUUID();
  const parts=Array.from({length:10},(_,i)=>Buffer.alloc(i,i));
  const specs=parts.map(bytes=>({name:"datos.bin",size:bytes.length}));
  const batch={type:"attach",room,request_id:batchId,body:"grupo",...specs[0],extra_files:specs.slice(1)};
  for(let attempt=0;attempt<2;attempt++){
    for(const [position,data] of parts.entries()){
      a.send({type:"upload",room,transfer:batchId,position,offset:0,chunk:data.toString("base64")});
      await a.next("uploaded");
      if(position===0){
        a.send(batch);
        await a.next("error",e=>e.request_id===batchId);
      }
    }
    a.send({type:"upload",room,transfer:batchId,position:10,offset:0,chunk:""});
    assert.match((await a.next("error",e=>e.request_id===batchId)).detail,/adjuntos/);
    a.send(batch);
    const sent=(await a.next("message",e=>e.message.request_id===batchId)).message;
    assert.deepEqual(JSON.parse(sent.extra_files),specs.slice(1).map(f=>[f.name,f.size]));
    if(!attempt) {
      const remote=(await b.next("message",e=>e.message.request_id===batchId)).message;
      assert.equal(sent.id,remote.id);
      for(const [position,data] of parts.entries()){
        b.send({type:"download",room,message:remote.id,position,offset:0});
        assert.equal((await b.next("downloaded",e=>e.position===position)).chunk,data.toString("base64"));
      }
    }
  }
  b.send({type:"history",room});
  const batchRows=(await b.next("history")).messages.filter(m=>m.request_id===batchId);
  assert.equal(batchRows.length,1);
  a.send({type:"delete",room,message:batchRows[0].id});
  assert.equal((await b.next("changed",e=>e.message.id===batchRows[0].id)).message.extra_files ?? null,null);
  b.send({type:"download",room,message:batchRows[0].id,position:1,offset:0});
  await b.next("error",e=>e.request_id==="file:"+batchRows[0].id+":1");
  const chunks = [];
  for (let offset = 0; offset < contents.length; offset += chunkSize) {
    b.send({ type: "download", room, message: file.id, offset });
    chunks.push(Buffer.from((await b.next("downloaded")).chunk, "base64"));
  }
  assert.deepEqual(Buffer.concat(chunks), contents);
  c.send({ type: "download", room, message: file.id, offset: 0 });
  await c.next("error");
  const other = await client("b" + suffix, false);
  assert(other.ready.rooms.find(r=>r.id===room).history_revision>reconnected.ready.rooms.find(r=>r.id===room).history_revision);
  other.send({ type: "history", room });
  assert((await other.next("history")).messages.some((m) => m.id === first.id && m.reactions));
  a.send({ type: "delete", room, message: file.id });
  assert.equal((await b.next("changed", (e) => e.message.deleted)).message.filename, null);
  b.send({ type: "download", room, message: file.id, offset: 0 });
  await b.next("error");
  c.send({ type: "create_room", name: "no" });
  await c.next("error");
  const png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGOQMGgAAAEsAMkddXzRAAAAAElFTkSuQmCC";
  const name="qa_"+suffix, request_id=crypto.randomUUID();
  a.send({type:"upload",room,offset:0,transfer:request_id,chunk:png});await a.next("uploaded");
  a.send({type:"create_asset",room,request_id,name,kind:"emoji",size:Buffer.from(png,"base64").length});
  await a.next("asset_saved");await b.next("assets_changed");b.send({type:"list_assets",after:0});
  const asset=(await b.next("assets")).assets.find(row=>row[2]===name);
  assert.equal(asset[3],a.ready.account);
  b.send({type:"asset_data",id:asset[0],offset:0,request_id:crypto.randomUUID()});
  assert.equal((await b.next("asset_data")).chunk,png);
  b.send({type:"react",room,message:first.id,emoji:":"+name+":",enabled:true});
  assert(JSON.parse((await a.next("changed",e=>e.message.reactions?.includes(name))).message.reactions).some(row=>row[1]===":"+name+":"));
  c.send({type:"delete_asset",id:asset[0],request_id:crypto.randomUUID()});await c.next("error");
  a.send({type:"delete_asset",id:asset[0],request_id:crypto.randomUUID()});await a.next("asset_saved");
  b.send({type:"asset_data",id:asset[0],offset:0,request_id:crypto.randomUUID()});await b.next("error");
  b.send({type:"room_settings",room:publicRoom,description:"prueba",audio_enabled:false,video_enabled:false});await b.next("error");
  const stickerUpload=crypto.randomUUID();
  a.send({type:"upload",room,offset:0,transfer:stickerUpload,chunk:png});await a.next("uploaded");
  a.send({type:"create_asset",room,request_id:stickerUpload,name,kind:"sticker",size:Buffer.from(png,"base64").length});
  await a.next("asset_saved");a.send({type:"list_assets",after:0});
  const sticker=(await a.next("assets")).assets.find(row=>row[2]===name && row[1]==="sticker")[0];
  const stamp={type:"send",room,request_id:crypto.randomUUID(),sticker,body:""};
  a.send(stamp);
  const posted=(await b.next("message",e=>e.message.sticker===sticker)).message;
  a.send({type:"delete_asset",id:sticker,request_id:crypto.randomUUID()});await a.next("asset_saved");
  a.send(stamp);await a.next("message",e=>e.message.id===posted.id);
  b.send({type:"download",room,message:posted.id,offset:0});assert.equal((await b.next("downloaded")).chunk,png);
  a.send({...stamp,request_id:crypto.randomUUID()});await a.next("error");
  a.send({type:"profile",display_name:"Foto",avatar_png:png});
  const photo=(await a.next("profile_saved")).profile[1];
  b.send({type:"avatar",id:photo.slice(6)});
  assert.equal((await b.next("avatar")).png,png);
  a.send({ type: "profile", display_name: "Alias QA", avatar_url: "https://example.org/avatar.png" });
  assert.match((await a.next("error")).detail, /foto propia/);
  a.send({ type: "profile", display_name: "Alias QA", avatar_url: photo });
  assert.equal((await a.next("profile_saved")).profile[1], photo);
  b.send({ type: "members", room });
  assert((await b.next("members")).members.some((row) => row[1] === "Alias QA"));
  if (process.env.PRIVATECHAT_TEST_OWNER) {
    const owner = await client(process.env.PRIVATECHAT_TEST_OWNER, false, "Local-test-pass");
    owner.send({ type: "set_rank", username: "b" + suffix, rank: 1 });
    await owner.next("admin_done");
    owner.send({ type: "create_room", name: "Nuevo " + suffix });
    const pub = (await owner.next("room_added")).info.id;
    await b.next("room_added", (e) => e.info.id === pub);
    await c.next("room_added", (e) => e.info.id === pub);
    owner.send({type:"room_settings",room:pub,description:"Información del canal",audio_enabled:true,video_enabled:true});
    assert.equal((await b.next("room_settings",e=>e.room===pub)).description,"Información del canal");
    owner.send({ type: "rename_room", room: pub, name: "Renombrado " + suffix });
    assert.equal((await b.next("room_renamed")).name, "Renombrado " + suffix);
    c.send({ type: "send", room: pub, request_id: crypto.randomUUID(), body: "moderable" });
    const post = (await b.next("message", (e) => e.message.room === pub)).message;
    b.send({ type: "delete", room: pub, message: post.id });
    await c.next("changed", (e) => e.message.deleted);
    owner.send({ type: "move_member", room: pub, username: "c" + suffix });
    await c.next("room_removed");
    c.send({ type: "history", room: pub });
    await c.next("error");
    owner.send({ type: "archive_room", room: pub });
    await b.next("room_archived");
    b.send({ type: "history", room: pub });
    await b.next("error");
  }
  console.log(
    "PASS private chat, access checks, replies, edit, delete, reactions, search, typing, attachment round trip, reconnect, profiles and permissions",
  );
} finally {
  for (const ws of sockets) ws.close();
  server.kill();
}
