"""Exercise WebRTC and the Tauri UI with two synthetic devices on Windows.

Set PRIVATECHAT_TEST_DATABASE_URL to a disposable MariaDB database and pass the
directory containing both compiled executables. Requires Python websockets>=15.
"""
import asyncio
import json
import os
import secrets
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import urllib.request
import uuid
from contextlib import ExitStack

import websockets


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def media_port():
    for _ in range(100):
        port = 20000 + secrets.randbelow(25000)
        with socket.socket() as tcp, socket.socket(type=socket.SOCK_DGRAM) as udp:
            try:
                udp.bind(("127.0.0.1", port))
                tcp.bind(("127.0.0.1", port))
                return port
            except OSError:
                continue
    raise RuntimeError("No hay un puerto TCP/UDP libre para la llamada de prueba.")


def launch(stack, directory, binary, env, **kwargs):
    process = subprocess.Popen(
        [str(directory / binary)], env={**os.environ, **env},
        creationflags=subprocess.CREATE_NO_WINDOW, **kwargs,
    )
    def stop():
        if process.poll() is None:
            process.terminate()
        process.wait(timeout=10)
    stack.callback(stop)
    return process


class Window:
    def __init__(self, ws):
        self.ws = ws
        self.sequence = 0

    @classmethod
    async def open(cls, stack, directory, address, username, register=True, mobile_web=False, password="Local-test-pass"):
        port = free_port()
        profile = stack.enter_context(tempfile.TemporaryDirectory(ignore_cleanup_errors=True))
        process = launch(stack, directory, "privatechat-windows.exe", {
            "WEBVIEW2_USER_DATA_FOLDER": profile,
            "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS":
                f"--remote-debugging-port={port} --use-fake-device-for-media-stream "
                "--use-fake-ui-for-media-stream --autoplay-policy=no-user-gesture-required"
                + (" --allow-loopback-in-peer-connection" if os.getenv("PRIVATECHAT_TEST_MEDIA_LOSS") else ""),
        })
        for _ in range(100):
            if process.poll() is not None:
                raise RuntimeError("Windows client exited")
            try:
                with urllib.request.urlopen(f"http://127.0.0.1:{port}/json/list", timeout=1) as response:
                    page = next(p for p in json.load(response) if p["type"] == "page")
                ws = await websockets.connect(page["webSocketDebuggerUrl"], proxy=None)
                break
            except (OSError, StopIteration):
                await asyncio.sleep(.2)
        else:
            raise RuntimeError("WebView2 did not start")
        window = cls(ws)
        window.pid = process.pid
        if mobile_web:
            await window.wait("!!document.querySelector('#access')?.onsubmit")
            mobile_url=address.replace("ws://","http://").replace("/v1/chat","/app/")
            await ws.send(json.dumps({"id":0,"method":"Page.navigate","params":{"url":mobile_url}}))
            while json.loads(await asyncio.wait_for(ws.recv(),10)).get("id") != 0:
                pass
            await window.wait("location.href===" + json.dumps(mobile_url) + " && !!window.PrivateChatMobile")
        await window.wait("!!document.querySelector('#access')?.onsubmit")
        await window.eval("""window.testPCs = [];
            window.RTCPeerConnection = class extends window.RTCPeerConnection {
                constructor(...args) { super(...args); window.testPCs.push(this); }
            }; true""")
        await window.eval("el('address').value=" + json.dumps(address))
        await window.eval("el('username').value=" + json.dumps(username))
        submit = "[value=register]" if register else "#access button:not([value])"
        await window.eval("el('password').value=" + json.dumps(password) + ";document.querySelector(" + json.dumps(submit) + ").click()")
        await window.wait("!el('chat').hidden")
        return window

    async def eval(self, expr, user_gesture=False):
        self.sequence += 1
        await self.ws.send(json.dumps({"id":self.sequence, "method":"Runtime.evaluate",
            "params":{"expression":expr, "returnByValue":True, "awaitPromise":True, "userGesture":user_gesture}}))
        while True:
            msg = json.loads(await asyncio.wait_for(self.ws.recv(), 15))
            if msg.get("id") != self.sequence:
                continue
            result = msg["result"]
            if "exceptionDetails" in result:
                raise RuntimeError(result["result"].get("description", result["exceptionDetails"]))
            return result["result"].get("value")

    async def wait(self, expr):
        for _ in range(100):
            if await self.eval(expr):
                return
            await asyncio.sleep(.2)
        raise AssertionError(f"{expr}\n{await self.eval('document.body.innerText')}")

    def native_handle(self):
        import ctypes
        from ctypes import wintypes
        handles=[]
        callback_type=ctypes.WINFUNCTYPE(wintypes.BOOL,wintypes.HWND,wintypes.LPARAM)
        @callback_type
        def visit(hwnd,_):
            pid=wintypes.DWORD()
            ctypes.windll.user32.GetWindowThreadProcessId(wintypes.HWND(hwnd),ctypes.byref(pid))
            if pid.value==self.pid and ctypes.windll.user32.IsWindowVisible(wintypes.HWND(hwnd)):
                handles.append(wintypes.HWND(hwnd))
            return True
        ctypes.windll.user32.EnumWindows(visit,0)
        return handles[0]

    async def foreground(self):
        self.sequence += 1
        await self.ws.send(json.dumps({"id":self.sequence,"method":"Page.bringToFront"}))
        while json.loads(await asyncio.wait_for(self.ws.recv(), 10)).get("id") != self.sequence:
            pass

    async def click(self, id):
        await self.eval(f"el('{id}').click()")

    async def received(self, kind):
        await self.wait(f"""(async () => {{
            for (const pc of testPCs.filter(p => p.connectionState === 'connected')) {{
                const entries = Array.from((await pc.getStats()).values());
                if (entries.some(s => s.type === 'inbound-rtp' && s.kind === '{kind}' &&
                    s.packetsReceived > 0 && (s.kind !== 'video' || s.framesDecoded > 0))) return true;
            }}
            return false;
        }})()""")


async def main():
    directory = Path(sys.argv[1]).resolve()
    with ExitStack() as stack:
        server = launch(stack, directory, "privatechat-server.exe", {
            "PRIVATECHAT_DATABASE_URL": os.environ["PRIVATECHAT_TEST_DATABASE_URL"],
            "PRIVATECHAT_BIND": "127.0.0.1:0", "PRIVATECHAT_MEDIA_IP": "127.0.0.1",
            "PRIVATECHAT_MEDIA_ANNOUNCE": "127.0.0.1", "PRIVATECHAT_MEDIA_PORT": str(media_port()),
            "PRIVATECHAT_ICE_SERVERS": "[]",
        }, stdout=subprocess.PIPE, text=True)
        address = server.stdout.readline().strip().removeprefix("PrivateChat listening on ")
        if not address:
            raise RuntimeError("El servidor de prueba no pudo iniciar.")
        url = f"ws://{address}/v1/chat"
        suffix = uuid.uuid4().hex[:10]
        owner = os.environ.get("PRIVATECHAT_TEST_OWNER")
        a = await Window.open(stack, directory, url, owner or "rtcA_" + suffix, register=not owner)
        b = await Window.open(stack, directory, url, "rtcB_" + suffix)
        await a.eval("""el('format-toggle').click();el('draft').value='prueba';el('draft').setSelectionRange(0,6);
            el('format-tools').querySelector('[aria-label=Negrita]').click();el('preview-toggle').click();
            if(el('draft-preview').querySelector('strong')?.textContent!=='prueba') throw Error('Vista previa de formato');
            el('preview-toggle').click();el('format-toggle').click();""")
        await a.eval("""window.savedMessages=rooms.get(selected).messages;const room=rooms.get(selected);room.messages=new Map();
            for(let i=1;i<=1000;i++)room.messages.set(i,{id:i,room:selected,author_id:account,username:"QA",sent_ms:i,
                body:i%5===0?"texto largo ".repeat(45):"mensaje "+i});renderRoom();el("scroll").scrollTop=el("scroll").scrollHeight/2;""")
        await a.wait("Number(el('messages').firstElementChild?.dataset.messageId)>100 && el('messages').children.length<100")
        await a.eval("rooms.get(selected).messages=savedMessages;renderRoom();el('scroll').scrollTop=el('scroll').scrollHeight")
        await a.click("open-assets")
        await a.eval("""(async()=>{const c=document.createElement('canvas');c.width=c.height=16;
            const png=await new Promise(done=>c.toBlob(done));const files=new DataTransfer();
            files.items.add(new File([png],'saludo.png',{type:'image/png'}));el('asset-file').files=files.files;
            el('asset-name').value='ui_'+""" + json.dumps(suffix) + """;el('asset-form').requestSubmit();})()""")
        await a.wait("el('asset-feedback').textContent==='Imagen guardada.'")
        token="ui_"+suffix
        await a.wait("[...el('asset-items').querySelectorAll('button')].some(b=>b.textContent==="+json.dumps(token)+")")
        await a.eval("[...el('asset-items').querySelectorAll('button')].find(b=>b.textContent==="+json.dumps(token)+").click();el('composer').requestSubmit()")
        await b.wait("[...el('messages').querySelectorAll('img.custom-emoji')].some(i=>i.alt===" + json.dumps(":"+token+":") + ")")
        await b.eval("[...el('messages').querySelectorAll('img.custom-emoji')].find(i=>i.alt===" + json.dumps(":"+token+":") + ").scrollIntoView({block:'center'})")
        await b.wait("[...el('messages').querySelectorAll('img.custom-emoji')].some(i=>i.alt===" + json.dumps(":"+token+":") + " && i.naturalWidth===16)")
        marker = "mensaje de prueba " + suffix
        await a.eval("el('draft').value=" + json.dumps(marker) + ";el('composer').requestSubmit()")
        await b.wait("el('messages').textContent.includes(" + json.dumps(marker) + ")")
        await a.wait("el('messages').textContent.includes(" + json.dumps(marker) + ")")
        await a.eval("window.parentId=[...rooms.get(selected).messages.values()].find(m=>m.body===" + json.dumps(marker) + ").id")
        await a.eval("""window.chatRow=id=>el('messages').querySelector('[data-message-id="'+id+'"]');
            sendCommand({type:'send',room:selected,body:'respuesta QA',reply_to:parentId,request_id:crypto.randomUUID()})""")
        await a.wait("!!el('messages').querySelector('[data-reply-to=\"'+parentId+'\"]')")
        await a.eval("""window.replyNode=el('messages').querySelector('[data-reply-to="'+parentId+'"]');
            window.actions=replyNode.querySelector('details');
            if (actions.querySelector('button')) throw Error('Se crearon acciones con el menú cerrado');
            actions.open=true""")
        await a.wait("actions.textContent.includes('Responder')")
        await a.eval("""sendCommand({type:'react',room:selected,message:parentId,emoji:'🎉',enabled:true})""")
        await a.wait("chatRow(parentId).querySelector('button[aria-pressed=true]') && replyNode.isConnected && actions.open")
        await a.eval("""sendCommand({type:'edit',room:selected,message:parentId,body:'mensaje de prueba editado'})""")
        await a.wait("el('messages').querySelector('[data-reply-to=\"'+parentId+'\"] blockquote').textContent.includes('prueba editado')")
        await b.eval("el('search-panel').open=true;el('query').value='prueba';el('search').requestSubmit()")
        await b.wait("el('results').textContent.includes('mensaje de prueba')")
        await a.eval("""const fileList=new DataTransfer();
            for(const name of ['uno.txt','dos.txt']) fileList.items.add(new File([name],name));
            el('attachment').files=fileList.files;el('attachment').dispatchEvent(new Event('change'));
            el('draft').value='adjuntos '+parentId;el('composer').requestSubmit()""")
        pid=await a.eval("parentId")
        await b.wait(f"""[...el('messages').children].some(li=>li.textContent.includes('adjuntos {pid}') &&
            li.textContent.includes('Descargar uno.txt') &&
            li.textContent.includes('Descargar dos.txt'))""")
        await b.eval("window.oldRetry=scheduleRetry;scheduleRetry=()=>{};invoke('disconnect')")
        await b.wait("!ready")
        await a.eval("""window.batch=[...rooms.get(selected).messages.values()].find(m=>m.filename==='uno.txt' && m.body==='adjuntos '+parentId);
            sendCommand({type:'edit',room:selected,message:parentId,body:'editado sin conexión '+parentId});
            sendCommand({type:'react',room:selected,message:parentId,emoji:'🎉',enabled:false});
            sendCommand({type:'delete',room:selected,message:batch.id});
            sendCommand({type:'send',room:selected,request_id:crypto.randomUUID(),body:'nuevo '+parentId})""")
        await a.wait("rooms.get(selected).messages.get(batch.id).deleted && el('messages').textContent.includes('nuevo '+parentId)")
        pid,bid=await a.eval("[parentId,batch.id]")
        await b.eval("scheduleRetry=oldRetry;start(false)")
        await b.wait(f"""ready && rooms.get(selected)?.loaded && rooms.get(selected).messages.get({bid})?.deleted &&
            rooms.get(selected).messages.get({pid})?.body==='editado sin conexión {pid}' &&
            !rooms.get(selected).messages.get({pid}).reactions && el('messages').textContent.includes('nuevo {pid}')""")
        await a.click("profile-nav")
        await a.wait("!el('settings').hidden && el('text-page').hidden")
        await a.eval("""(async()=>{const canvas=document.createElement('canvas');canvas.width=canvas.height=32;
            const g=canvas.getContext('2d');g.fillStyle='#fd6544';g.fillRect(0,0,32,32);
            const blob=await new Promise(r=>canvas.toBlob(r));const t=new DataTransfer();t.items.add(new File([blob],'avatar.png',{type:'image/png'}));
            el('profile-file').files=t.files;})()""")
        await a.eval("el('profile-name').value='Cuenta de prueba';el('profile-form').requestSubmit()")
        await a.wait("el('avatar').textContent === 'CU' && el('avatar').querySelector('img')?.naturalWidth===128")
        await a.click("remove-avatar")
        await a.eval("el('profile-form').requestSubmit()")
        await a.wait("el('remove-avatar').hidden && !el('avatar').querySelector('img') && !el('profile-form').dataset.photo")
        assert (await a.eval("invoke('check_desktop_update')")).get("configured") is not None
        await a.click("audio-tab")
        await a.wait("el('audioinput').options.length>1 && el('audiooutput').options.length>1")
        await a.eval("""const gain=el('mic-gain');gain.value=gain.max;gain.dispatchEvent(new Event('input'));
            if(getComputedStyle(gain).getPropertyValue('--fill').trim()!=='100%')throw Error('Extremo del volumen');
            const theme=el('theme-mode');const saved=theme.value;
            for(const value of ['light','dark']){theme.value=value;theme.onchange();
                const css=getComputedStyle(theme.options[0]);
                if(css.backgroundColor==='rgba(0, 0, 0, 0)' || css.color===css.backgroundColor)throw Error('Contraste de opciones');}
            theme.value=saved;theme.onchange()""")
        await a.eval("""el('mic-gain').value=135;el('mic-gain').dispatchEvent(new Event('input'));
            if(document.querySelector('output[for=mic-gain]').textContent!=='135%')throw Error('Volumen de entrada');""")
        await a.click("friends-nav")
        await a.eval("el('friend-name').value=" + json.dumps("rtcB_" + suffix) + ";el('add-friend').requestSubmit()")
        await a.wait("el('friend-list').textContent.includes('rtcB_')")
        await a.eval("document.querySelector('#voice-rooms button').click()")
        await a.click("enter-voice")
        await a.wait("!el('mic').disabled && !el('call-panel').hidden")
        await a.click("mic")
        await a.wait("el('mic').getAttribute('aria-pressed') === 'true'")
        await b.eval("document.querySelector('#voice-rooms button').click()")
        await b.click("enter-voice")
        await b.wait("!el('camera').disabled && !el('call-panel').hidden")
        await b.click("camera")
        await a.received("video")
        await b.received("audio")
        await b.eval("""window.localVoiceRow=()=>Array.from(document.querySelectorAll('.voice-person')).find(n=>n.dataset.account!==String(account));
            localVoiceRow().click();document.querySelector('[data-operation="local-mute"]').click()""")
        await b.wait("document.querySelector('#call-media audio').muted && localVoiceRow().dataset.localMuted==='true'")
        await a.wait("el('mic').getAttribute('aria-pressed')==='true'")
        await b.eval("""localVoiceRow().click();document.querySelector('[data-operation="local-mute"]').click()""")
        await b.wait("!document.querySelector('#call-media audio').muted")
        await b.eval("""const [voice,screen]=el('participants').querySelectorAll('.participant-volume');
            voice.value='34';voice.dispatchEvent(new Event('input'));
            screen.value='11';screen.dispatchEvent(new Event('input'));""")
        await b.wait("document.querySelector('#call-media audio')?.volume===0.34")
        codec = await a.eval("""(async () => {
            for (const pc of testPCs) {
                const stats = await pc.getStats();
                for (const s of stats.values()) if (s.type==='inbound-rtp' && s.framesDecoded>0)
                    return stats.get(s.codecId)?.mimeType;
            }
        })()""")
        print("Decoded camera codec:", codec)
        if await b.eval("Array.from(el('video-codec').options).some(o=>o.value==='video/AV1')"):
            await b.click("camera")
            await a.wait("!document.querySelector('#call-media video')")
            await b.eval("el('video-codec').value='video/AV1'")
            await b.click("camera")
            await a.wait("""(async()=>{for(const pc of testPCs){const s=await pc.getStats();
                if([...s.values()].some(r=>r.type==='inbound-rtp' && r.framesDecoded>0 && s.get(r.codecId)?.mimeType==='video/AV1'))return true;}return false;})()""")
            print("Decoded camera codec: video/AV1")
        await b.eval("el('resolution').value='1280';el('fps').value='24';el('bitrate').value='2000';el('apply-quality').click()")
        await a.wait("Array.from(document.querySelectorAll('#call-media video')).some(v=>v.videoWidth===1280)")
        await b.wait("!el('apply-quality').disabled")
        await b.click("screen")
        await b.wait("el('share-dialog').open && el('capture-window').children.length>0")
        await b.eval("""el('capture-mode').value='window';el('capture-mode').dispatchEvent(new Event('change'));
            const sample=el('capture-window').firstElementChild.cloneNode(true);
            sample.querySelector('span').textContent='Título muy largo '.repeat(80);
            for(let i=0;i<25;i++) el('capture-window').append(sample.cloneNode(true));
            const d=el('share-dialog'), list=el('capture-window');
            if(!el('share-ok').disabled || d.scrollWidth>d.clientWidth+1 || d.offsetWidth>410 ||
               d.getBoundingClientRect().height>innerHeight || list.clientHeight>145 || list.scrollHeight<=list.clientHeight)
                throw new Error('El selector de ventana desbordó el modal');
            Array.from(list.children).find(row=>row.title==='PrivateChat').querySelector('input').click();
            el('share-audio').click();if(el('share-audio-scope').hidden || el('share-audio-source').value!=='app')throw Error('Audio de ventana');el('share-ok').click()""")
        await b.wait("el('call-status').textContent.includes('Audio de la aplicación')")
        print("Native window:", await b.eval("el('call-status').textContent"))
        await a.wait("Array.from(document.querySelectorAll('#call-media video')).filter(v => v.videoWidth > 0).length === 2")
        await a.received("audio")
        await a.eval("""const [voice,share]=el('participants').querySelectorAll('.participant-volume');
            share.value='18';share.dispatchEvent(new Event('input'));
            voice.value='51';voice.dispatchEvent(new Event('input'));""")
        await a.wait("document.querySelector('#call-media audio')?.volume===0.18")
        await b.click("mic")
        await a.wait("Array.from(document.querySelectorAll('#call-media audio'),n=>n.volume).sort().join(',')==='0.18,0.51'")
        await b.click("mic")
        await a.wait("document.querySelectorAll('#call-media audio').length===1")
        await a.wait("document.querySelector('.screen-frame')?.closest('figure')?.querySelector('button.link')?.disabled")
        await b.eval("""const f=document.querySelector('.screen-frame').closest('figure');f.querySelector('button.link').click();
            Array.from(f.querySelectorAll('.ink-options button')).find(x=>x.textContent==='Permitir anotaciones').click();""")
        await a.wait("!document.querySelector('.screen-frame').closest('figure').querySelector('button.link').disabled")
        await a.eval("""const pen=document.querySelector(".screen-frame svg");const f=pen.closest("figure");f.querySelector("button.link").click();
            Array.from(f.querySelectorAll('.ink-options button')).find(x=>x.textContent==='Dibujar').click();
            const rect=pen.getBoundingClientRect();const opts={pointerId:1,pointerType:'mouse',isPrimary:true,button:0,clientX:rect.x+1,clientY:rect.y+1};
            pen.setPointerCapture=()=>{};pen.dispatchEvent(new PointerEvent("pointerdown",opts));
            pen.dispatchEvent(new PointerEvent("pointerup",{...opts,clientX:rect.right-1,clientY:rect.bottom-1}));true""")
        await b.wait("!!document.querySelector('.screen-frame polyline')")
        await b.eval("""const opts=document.querySelector('.screen-frame').closest('figure').querySelector('.ink-options');
            Array.from(opts.querySelectorAll('button')).find(x=>x.textContent==='Mostrar trazos en mi escritorio').click();""")
        await b.wait("document.querySelector('.ink-options').textContent.includes('Ocultar trazos del escritorio')")
        await a.eval("""const v=document.querySelector('.video-viewport');v.dispatchEvent(new KeyboardEvent('keydown',{key:'+'}));
            if(!v.classList.contains('zoomed'))throw Error('Zoom');v.dispatchEvent(new KeyboardEvent('keydown',{key:'0'}));""")
        await a.eval("""window.watched=document.querySelector('.screen-frame video');window.trackBefore=watched.srcObject;
            window.timeBefore=watched.currentTime;watched.click()""")
        await a.wait("watched.closest('figure').classList.contains('featured') && watched.srcObject===trackBefore && watched.currentTime>timeBefore+0.5")
        await b.click("switch-screen")
        await b.wait("el('share-dialog').open")
        await b.eval("el('share-dialog').close('cancel')")
        await a.wait("watched.isConnected && watched.srcObject===trackBefore")
        await b.wait("!el('switch-screen').disabled")
        await b.click("switch-screen")
        await b.wait("el('share-dialog').open && el('share-monitor').options.length>0")
        await b.click("share-ok")
        await a.wait("!watched.isConnected && document.querySelector('.screen-frame video')?.currentTime>0")
        await b.wait("!el('switch-screen').disabled")
        await b.click("screen")
        await a.wait("document.querySelectorAll('#call-media video').length === 1")
        if os.environ.get("PRIVATECHAT_TEST_NATIVE_MONITOR"):
            await b.click("screen")
            await b.wait("el('share-dialog').open && !el('share-audio').checked")
            await b.click("share-ok")
            await a.wait("!!document.querySelector('.screen-frame video')?.videoWidth")
            print("Native capture:",await b.eval("el('call-status').textContent"))
            await b.click("screen")
            await a.wait("!document.querySelector('.screen-frame')")
        await a.eval("window.beforeFloat={w:outerWidth,h:outerHeight,video:document.querySelector('#call-media video'),time:document.querySelector('#call-media video').currentTime}")
        await a.click("call-window")
        await a.wait("getComputedStyle(el('call-panel')).position==='fixed' && !el('text-page').hidden && !el('call-grip').hidden")
        await a.eval("window.initialLeft=el('call-panel').getBoundingClientRect().left;el('call-grip').dispatchEvent(new KeyboardEvent('keydown',{key:'ArrowLeft',bubbles:true}))")
        await a.wait("el('call-panel').getBoundingClientRect().left<initialLeft")
        await a.click("friends-nav")
        await a.wait("!el('friends').hidden && beforeFloat.video.isConnected && beforeFloat.video.currentTime>beforeFloat.time && outerWidth===beforeFloat.w && outerHeight===beforeFloat.h")
        await a.click("call-window")
        await a.wait("page==='voice' && !el('call-panel').classList.contains('is-floating') && beforeFloat.video===document.querySelector('#call-media video')")
        await a.click("profile-nav")
        await a.click("audio-tab")
        await a.click("ptt")
        await a.click("ptt-key")
        await a.eval("window.dispatchEvent(new KeyboardEvent('keydown',{code:'F8',key:'F8'}))")
        await a.eval("el('talk').focus();window.dispatchEvent(new KeyboardEvent('keyup',{code:'F8'}))")
        await a.wait("testPCs.some(pc=>pc.getSenders().some(s=>s.track?.kind==='audio' && !s.track.enabled))")
        await a.eval("el('talk').dispatchEvent(new KeyboardEvent('keydown',{code:'F8',bubbles:true}))")
        await a.wait("testPCs.some(pc=>pc.getSenders().some(s=>s.track?.kind==='audio' && s.track.enabled))")
        await a.eval("window.dispatchEvent(new KeyboardEvent('keyup',{code:'F8'}))")
        await a.click("ptt-key")
        await a.eval("window.dispatchEvent(new KeyboardEvent('keydown',{code:'F24',key:'F24'}))")
        await a.click("ptt-background")
        import ctypes
        keyboard=ctypes.windll.user32
        sender_window=a.native_handle()
        keyboard.ShowWindowAsync(sender_window,6)
        keyboard.SetForegroundWindow(b.native_handle())
        await b.foreground()
        await a.wait("!document.hasFocus()")
        try:
            keyboard.keybd_event(0x87,0,0,0)
            await a.wait("testPCs.some(pc=>pc.getSenders().some(s=>s.track?.kind==='audio' && s.track.enabled))")
        finally:
            keyboard.keybd_event(0x87,0,2,0)
        await a.wait("testPCs.some(pc=>pc.getSenders().some(s=>s.track?.kind==='audio' && !s.track.enabled))")
        keyboard.ShowWindowAsync(sender_window,9)
        await a.click('ptt')
        await a.eval("document.querySelectorAll('nav button')[1].click()")
        await a.wait("!el('call-panel').hidden && el('room-title').textContent.includes('Desarrollo')")
        await a.click("mic")
        await b.wait("!document.querySelector('#call-media audio')")
        if await a.eval("rank >= 2"):
            await a.eval("""window.qaRoom=PrivateChatCalls.room();sendCommand({type:'room_settings',room:qaRoom,
                audio_enabled:true,video_enabled:false,description:'Sólo voz'});""")
            await b.wait("el('camera').disabled && el('screen').disabled && el('camera').getAttribute('aria-pressed')==='false'")
            await a.eval("sendCommand({type:'room_settings',room:qaRoom,audio_enabled:true,video_enabled:true,description:''})")
            await b.wait("!el('camera').disabled && !el('screen').disabled")
        if await a.eval("rank > 0"):
            await b.click("mic")
            await a.wait("!!document.querySelector('#call-media audio')")
            await a.eval("document.querySelector('#participants button').click()")
            await b.wait("el('mic').disabled && el('mic').getAttribute('aria-pressed') === 'false'")
            await a.wait("!document.querySelector('#call-media audio')")
            await a.eval("document.querySelector('#participants button').click()")
            await b.wait("!el('mic').disabled")
            await a.eval("document.querySelector('#participants button[aria-label^=Mover]').click()")
            await b.wait("el('call-title').textContent.includes('Sala de equipo') && !el('mic').disabled")
            await b.click("leave-call")
            await b.eval("document.querySelector('#voice-rooms button').click()")
            await b.click("enter-voice")
            await a.wait("!!document.querySelector('#participants button[aria-label^=Desconectar]')")
            await a.eval("document.querySelector('#participants button[aria-label^=Desconectar]').click()")
            await b.wait("el('call-panel').hidden && el('notice').textContent.includes('desconectó')")
            await b.click("enter-voice")
            await a.wait("!!document.querySelector('#participants button[aria-label^=Expulsar]')")
            await a.eval("document.querySelector('#participants button[aria-label^=Expulsar]').click()")
            await b.wait("el('call-panel').hidden")
            await b.click("enter-voice")
            await b.wait("el('notice').textContent.includes('expulsado') && el('call-panel').hidden")
        else:
            await b.click("leave-call")
        await a.wait("!document.querySelector('#call-media video') && !el('participants').textContent.includes('rtcB_')")
        await a.click("leave-call")
        # Invitations may be rejected, retried and accepted. Hangup closes both endpoints.
        await a.eval("el('dial-user').value=" + json.dumps("rtcB_" + suffix))
        await a.eval("el('dial').requestSubmit()")
        await b.wait("!el('invitation').hidden")
        await b.click("decline-call")
        await a.wait("el('invitation').hidden")
        await a.eval("el('dial').requestSubmit()")
        await b.wait("!el('invitation').hidden")
        await b.click("answer-call")
        await a.wait("!el('call-panel').hidden && !el('mic').disabled")
        await b.wait("!el('call-panel').hidden && !el('mic').disabled")
        await b.click("mic")
        await a.received("audio")
        await a.click("leave-call")
        await b.wait("el('call-panel').hidden")
        web=await Window.open(stack,directory,url,"web_"+suffix,mobile_web=True)
        await web.wait("el('screen').hidden && el('capture-label').hidden")
        await web.eval("el('dial-user').value="+json.dumps("rtcB_"+suffix)+";document.querySelector('#dial button[value=chat]').click()")
        await web.wait("el('section-label').textContent === 'Mensaje directo'")
        await web.eval("el('draft').value='desde móvil';el('composer').requestSubmit()")
        await b.wait("Array.from(el('dm-rooms').children).some(x=>x.textContent.includes('web_"+suffix+"'))")
        await b.eval("Array.from(el('dm-rooms').children).find(x=>x.textContent.includes('web_"+suffix+"')).click()")
        await b.wait("el('messages').textContent.includes('desde móvil')")
        await b.eval("""el('alerts').value='none';el('alerts').onchange();
            window.incomingCount=0;const oldReceive=PrivateChatCalls.receive;
            PrivateChatCalls.receive=(event)=>{const handled=oldReceive(event);if(event.type==='direct_state' && event.stage==='incoming')incomingCount++;return handled;}""")
        await web.click('join-call')
        await b.wait("incomingCount===1 && el('invitation').hidden")
        await web.click('decline-call')
        await web.wait("el('invitation').hidden")
        await b.eval("el('alerts').value='all';el('alerts').onchange()")
        await web.click('join-call')
        await b.wait("!el('invitation').hidden")
        await b.click('answer-call')
        await web.wait("!el('call-panel').hidden && !el('mic').disabled")
        await web.click('mic')
        await b.received('audio')
        await web.click('leave-call')
        await web.ws.close()
        await a.ws.close()
        await b.ws.close()
        print("PASS: room audio/video RTP, screen tracks, channel navigation, mute, leave, private calls and hangup")


if __name__ == "__main__":
    asyncio.run(main())
