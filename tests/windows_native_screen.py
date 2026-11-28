"""Verify real hardware screen encoding and WebRTC delivery on a compatible Windows GPU.

Pass the build directory. An optional second FFmpeg-only client directory tests the fallback engine.
"""
import asyncio
import ctypes
import json
import os
import selectors
import socket
import threading
import time
from pathlib import Path
import subprocess
import sys
import uuid
from contextlib import ExitStack
from collections import deque
from windows_calls import Window, launch, media_port


class LossLink:
    """UDP loopback relay dropping three consecutive RTP packets per hundred on the selected hop."""
    def __init__(self, stack, port):
        self.enabled = False
        self.blackout = False
        self.binding_times = {}
        self.screen_peer = None
        self.downlink = os.getenv("PRIVATECHAT_TEST_MEDIA_LOSS") == "down"
        self.capacity = int(os.getenv("PRIVATECHAT_TEST_DOWNLINK_KBPS","0")) * 125
        self.credit = 0
        self.credit_time = 0
        self.dropped = 0
        self.packets = 0
        self.peak_bits = 0
        self.window = deque()
        self.window_bytes = 0
        self.done = threading.Event()
        self.server = ("127.0.0.2", port)
        self.front = stack.enter_context(socket.socket(type=socket.SOCK_DGRAM))
        self.front.bind(("127.0.0.1", port))
        self.thread = threading.Thread(target=self.run)
        self.thread.start()
        stack.callback(self.close)

    def close(self):
        self.done.set()
        self.thread.join()

    def drop(self, data):
        if len(data) < 12 or data[0] >> 6 != 2 or 192 <= data[1] <= 223:
            return False
        if self.blackout:
            return True
        if not self.enabled:
            return False
        now = time.monotonic()
        while self.window and self.window[0][0] <= now - 1:
            self.window_bytes -= self.window.popleft()[1]
        size = len(data) + 28  # Encrypted payload plus actual IPv4 and UDP headers.
        self.window.append((now, size))
        self.window_bytes += size
        self.peak_bits = max(self.peak_bits, self.window_bytes * 8)
        self.packets += 1
        if self.capacity:
            self.credit = min(self.capacity*.05,self.credit+(now-self.credit_time)*self.capacity)
            self.credit_time = now
            if size <= self.credit:
                self.credit -= size
                return False
        if self.capacity or self.packets % 100 < 3:
            self.dropped += 1
            return True
        return False

    def run(self):
        clients = {}
        with ExitStack() as sockets, selectors.DefaultSelector() as poll:
            poll.register(self.front, selectors.EVENT_READ)
            while not self.done.is_set():
                for key, _ in poll.select(.05):
                    try:
                        data, origin = key.fileobj.recvfrom(65535)
                    except ConnectionResetError:
                        continue  # Windows reports an ICMP closure after a test participant exits.
                    if key.fileobj is not self.front:
                        if not self.downlink or not self.drop(data):
                            self.front.sendto(data, key.data)
                        continue
                    if data[:2]==b"\x00\x01" and data[4:8]==b"\x21\x12\xa4\x42":
                        self.binding_times.setdefault(origin,deque(maxlen=64)).append(time.monotonic())
                    elif len(data)>12 and data[0]>>6==2 and data[1]&127==96:
                        self.screen_peer=origin
                    if origin not in clients:
                        upstream = sockets.enter_context(socket.socket(type=socket.SOCK_DGRAM))
                        upstream.connect(self.server)
                        clients[origin] = upstream
                        poll.register(upstream, selectors.EVENT_READ, origin)
                    if self.downlink or not self.drop(data):
                        clients[origin].send(data)


def set_test_server_paused(server, paused):
    # Hold only the disposable SFU launched by this test. Resume even on failure.
    assert server.poll() is None
    fn = ctypes.windll.ntdll.NtSuspendProcess if paused else ctypes.windll.ntdll.NtResumeProcess
    result = fn(ctypes.c_void_p(int(server._handle)))
    if result != 0:
        raise OSError(f"No se pudo cambiar el estado del servidor de prueba: {result}")


async def check(sender, receiver, codec, source, engine, window_title, fixture, server, automatic=False, link=None):
    browser_peers = await sender.eval("testPCs.length")
    width, height, fps, bitrate = {
        ("window","H264"):(480,360,30,2000),
        ("window","AV1"):(640,480,30,2000),
        ("monitor","H264"):(3840,2160,30,8000),
        ("monitor","AV1"):(2560,1440,30,8000),
    }[(source,codec)]
    if automatic:
        width, height = 1280, 720
    elif os.getenv("PRIVATECHAT_TEST_FULLHD60"):
        width, height, fps, bitrate = 1920, 1080, 60, 20000
    await sender.eval(f"el('resolution').value='{width}';el('fps').value='{fps}';el('bitrate').value='{0 if automatic else bitrate}'")
    await sender.eval("el('video-codec').value='video/" + codec + "'")
    if os.getenv("PRIVATECHAT_TEST_FULLHD60"):
        await sender.eval("el('content-hint').value='motion'")
    if source == "window":
        title = json.dumps(window_title)
        await sender.wait(f"window.__TAURI__.core.invoke('capture_windows').then(rows=>rows.some(([,name])=>name==={title}))")
    consent_test=bool(os.getenv("PRIVATECHAT_TEST_CONSENT"))
    if consent_test:
        fixture.stdin.write("motion\n");fixture.stdin.flush()
    await sender.foreground()
    await sender.click("screen")
    await sender.wait("el('share-dialog').open")
    if source == "window":
        await sender.wait(f"Array.from(el('capture-window').children).some(r=>r.title==={title})")
        await sender.eval(f"""el('capture-mode').value='window';el('capture-mode').onchange();
            Array.from(el('capture-window').children).find(r=>r.title==={title}).querySelector('input').click()""")
    if source=="monitor":
        await sender.wait("el('share-monitor').options.length>0")
        await sender.eval("el('share-monitor').selectedIndex=el('share-monitor').options.length-1")
    await sender.wait("!el('share-ok').disabled")
    await sender.click("share-ok")
    try:
        await sender.wait("el('screen').getAttribute('aria-pressed')==='true' || window.captureIssue")
    except AssertionError:
        print(await sender.eval("[el('share-dialog').open,el('share-dialog').returnValue,el('share-ok').disabled,el('call-status').textContent,el('resolution').value,el('screen').disabled,window.captureIssue]"), flush=True)
        raise
    issue = await sender.eval("window.captureIssue || ''")
    status = await sender.eval("el('call-status').textContent")
    assert not issue and engine in status and 'GPU D3D11' in status, (status, issue)
    assert await sender.eval("testPCs.length") == browser_peers, "Local preview opened an extra WebRTC connection"
    try:
        await sender.wait(f"document.querySelector('.screen-frame video')?.videoWidth==={width}")
    except AssertionError:
        for peer in (sender,receiver):
            print(await peer.eval("""(async()=>({videos:[...document.querySelectorAll('video')].map(v=>[v.videoWidth,v.videoHeight,v.readyState]),
              pcs:await Promise.all(testPCs.map(async p=>[p.connectionState,[...(await p.getStats()).values()]
              .filter(s=>s.type==='inbound-rtp'||s.type==='candidate-pair')
              .map(s=>[s.type,s.state,s.packetsReceived,s.framesDecoded,s.keyFramesDecoded])]))}))()"""), flush=True)
        raise
    await receiver.wait(f"document.querySelector('.screen-frame video')?.videoWidth==={width} && document.querySelector('.screen-frame video').videoHeight==={height} && document.querySelector('.screen-frame video').currentTime>0")
    if source == "window":
        # The sample window has a red interior. Check actual GPU pixels to catch
        # blank textures and swapped red/blue channels even on a static window.
        red_frame = """(()=>{const v=document.querySelector('.screen-frame video');
            if(!v?.videoWidth)return false;
            const c=document.createElement('canvas');c.width=c.height=1;
            const ctx=c.getContext('2d');ctx.drawImage(v,v.videoWidth>>1,v.videoHeight>>1,1,1,0,0,1,1);
            const [r,g,b]=ctx.getImageData(0,0,1,1).data;return r>160 && g<100 && b<100})()"""
        if not consent_test:
            try:
                await receiver.wait(red_frame)
            except AssertionError:
                for peer in (sender,receiver):
                    print(await peer.eval("""(()=>{const v=document.querySelector('.screen-frame video');if(!v)return el('call-status').textContent;
                        const ctx=document.createElement('canvas').getContext('2d');ctx.drawImage(v,0,0,1,1);
                        return [v.videoWidth,v.videoHeight,v.currentTime,Array.from(ctx.getImageData(0,0,1,1).data),el('call-status').textContent]})()"""),flush=True)
                raise
            await sender.foreground()
            await sender.eval("document.querySelector('.screen-frame video').scrollIntoView({block:'center'})")
            await sender.wait(red_frame)
            if codec == "H264" and not (link and link.capacity):
                await sender.click("call-window")
                await sender.wait("el('call-panel').classList.contains('is-floating')")
                await sender.wait(red_frame)
                await sender.foreground()
                await sender.eval("document.querySelector('.screen-frame').closest('figure').querySelector('[data-action=expand]').click()", user_gesture=True)
                await sender.wait("document.fullscreenElement?.tagName==='FIGURE'")
                await sender.wait(red_frame)
                await sender.eval("document.exitFullscreen()")
                await sender.click("call-window")
                await sender.eval("document.querySelector('.screen-frame').closest('figure').querySelector('[data-action=hide]').click()")
                fixture.stdin.write("green\n")
                fixture.stdin.flush()
                green_frame = red_frame.replace("r>160 && g<100", "g>160 && r<100")
                await receiver.wait(green_frame)
                await sender.eval("""(document.querySelector('.hidden-stream [data-action=show]') ||
                    [...el('stream-list').children].find(l=>l.textContent.startsWith('Vos')&&l.dataset.stream.endsWith('/screen')).querySelector('input')).click()""")
                await sender.wait(green_frame)
                fixture.stdin.write("red\n")
                fixture.stdin.flush()
                await sender.wait(red_frame)
        if os.getenv("PRIVATECHAT_TEST_DETAIL"):
            await receiver.foreground()
            fixture.stdin.write("detail\n"); fixture.stdin.flush()
            # Sample a fixed, textured region. Its pixels are identical at the
            # source while the surrounding picture moves and competes for bits.
            await receiver.eval("""window.readDetail=(()=>{
                const canvas=document.createElement('canvas');canvas.width=canvas.height=48;
                const ctx=canvas.getContext('2d',{willReadFrequently:true});
                return ()=>{const v=document.querySelector('.screen-frame video');
                    ctx.drawImage(v,(v.videoWidth>>1)-24,(v.videoHeight>>1)-24,48,48,0,0,48,48);
                    return ctx.getImageData(0,0,48,48).data.filter((_,i)=>i%4===1);};
            })()""")
            await receiver.wait("Math.max(...readDetail())-Math.min(...readDetail())>130")
            await asyncio.sleep(1)
            await receiver.eval("window.detailReference=readDetail()")
            fixture.stdin.write("detail-motion\n"); fixture.stdin.flush()
            await asyncio.sleep(1)
            await receiver.eval("""window.detailResult=undefined;window.detailFailure=undefined;
                (async()=>{
                const video=document.querySelector('.screen-frame video');
                const track=video.srcObject.getVideoTracks()[0], rx=testPCs.flatMap(pc=>pc.getReceivers()).find(r=>r.track===track);
                const keyCount=async()=>[...(await rx.getStats()).values()].find(r=>r.type==='inbound-rtp').keyFramesDecoded;
                const baseline=await keyCount(),samples=[], arrivals=[];
                let callback, keys=baseline;
                function frame(t){
                    const p=readDetail();
                    samples.push([t,p.reduce((sum,v,i)=>sum+Math.abs(v-detailReference[i]),0)/p.length]);
                    callback=video.requestVideoFrameCallback(frame);
                }
                callback=video.requestVideoFrameCallback(frame);
                try {
                    const until=performance.now()+33000;
                    while(performance.now()<until || (!arrivals.length && performance.now()<until+15000)){
                        await new Promise(r=>setTimeout(r,100));
                        const next=await keyCount();
                        if(next>keys) arrivals.push(performance.now());
                        keys=next;
                    }
                } finally {video.cancelVideoFrameCallback(callback);}
                const during=[],between=[];
                for(const [t,error] of samples)(arrivals.some(k=>t>=k-150 && t<=k+750)?during:between).push(error);
                function p95(values){values.sort((a,b)=>a-b);return values[Math.floor(values.length*.95)];}
                return {frames:samples.length,keys:keys-baseline,nearKey:p95(during),between:p95(between)};
            })().then(r=>window.detailResult=r,e=>window.detailFailure=String(e));true""")
            async with asyncio.timeout(55):
                while not await receiver.eval("Boolean(window.detailResult || window.detailFailure)"):
                    await asyncio.sleep(.5)
            result=await receiver.eval("window.detailResult || window.detailFailure")
            print(engine,"detail",result,flush=True)
            assert result["frames"]>30 and result["keys"]>=1 and "nearKey" in result and "between" in result, result
        fixture.stdin.write("motion\n")
        fixture.stdin.flush()
        await receiver.foreground()
        if os.getenv("PRIVATECHAT_TEST_CONSENT"):
            assert link and link.downlink
            start=time.monotonic()
            await asyncio.sleep(38)
            end=time.monotonic()
            checks=[t for t in list(link.binding_times.get(link.screen_peer,())) if start<t<end]
            gaps=[b-a for a,b in zip([start,*checks],[*checks,end])]
            print(f"Control ICE nativo durante movimiento: {len(checks)} solicitudes en 38 s, intervalo máximo {max(gaps):.2f} s",flush=True)
            assert len(checks)>=5 and max(gaps)<8, "El envío activo dejó de renovar el consentimiento ICE."
        if os.getenv("PRIVATECHAT_TEST_REFRESH_TRAIN"):
            history="JSON.parse(localStorage.getItem('privatechat.screenHealth.v1') || '[]').filter(r=>!r.consumerId && r.counters?.native)"
            before=await sender.eval(f"{history}.at(-1)")
            pid=json.dumps(before["producerId"])
            await asyncio.sleep(3.2)
            # A viewer reconnecting on a healthy path asks for independently
            # decodable frames. This must not collapse every viewer's resolution.
            for _ in range(4):
                await receiver.eval("document.querySelector('.screen-frame').closest('figure').querySelector('[data-action=hide]').click()")
                await receiver.wait("!document.querySelector('.screen-frame') && !!document.querySelector('.hidden-stream [data-action=show]')")
                await receiver.eval("document.querySelector('.hidden-stream [data-action=show]').click()")
                await receiver.wait(f"document.querySelector('.screen-frame video')?.videoWidth==={width}")
                await asyncio.sleep(.9)
            await sender.wait(f"{history}.some(r=>r.producerId==={pid} && r.counters.pli>={before['counters']['pli']+4})")
            after=await sender.eval(f"{history}.filter(r=>r.producerId==={pid}).at(-1).counters")
            assert after["width"]==width and after["targetKbps"]==before["counters"]["targetKbps"],after
            print(f"PASS cuatro pedidos de cuadro clave, {after['width']}x{after['height']} y objetivo {after['targetKbps']} kb/s",flush=True)
            # The limited-downlink scenario starts after the clean reconnects.
            await asyncio.sleep(3.2)
        if link:
            link.dropped = link.packets = 0
            link.peak_bits = link.window_bytes = 0
            link.window.clear()
            link.enabled = True
            if link.capacity:
                start = time.monotonic()
                async with asyncio.timeout(10):
                    await receiver.wait(f"document.querySelector('.screen-frame video')?.videoWidth <= {width//2} && document.querySelector('.screen-frame video').videoWidth > 0")
                print(f"Reanudó a resolución reducida a los {time.monotonic()-start:.2f} s",flush=True)
        rate, peak, decoded_fps, gaps, freezes, lost, jitter, dimensions = await receiver.eval("""(async()=>{
          const video=document.querySelector('.screen-frame video');
          const track=video.srcObject.getVideoTracks()[0];
          const rx=testPCs.flatMap(pc=>pc.getReceivers()).find(r=>r.track===track);
          const read=async()=>[...(await rx.getStats()).values()].find(s=>s.type==='inbound-rtp');
          await new Promise(r=>setTimeout(r,1000));
          const start=await read(), gaps=[];let previous=performance.now(), callback;
          function frame(now){gaps.push(now-previous);previous=now;callback=video.requestVideoFrameCallback(frame);}
          callback=video.requestVideoFrameCallback(frame);
          const samples=[start];let peak=0;
          for(let i=0;i<40;i++){
            await new Promise(r=>setTimeout(r,200));
            const sample=await read();
            samples.push(sample);
            if(samples.length===6) {
              const last=samples.shift();
              peak=Math.max(peak,(sample.bytesReceived-last.bytesReceived)*8/(sample.timestamp-last.timestamp));
            }
          }
          video.cancelVideoFrameCallback(callback);gaps.push(performance.now()-previous);gaps.sort((a,b)=>a-b);
          const end=await read();
          const seconds=(end.timestamp-start.timestamp)/1000;
          return [(end.bytesReceived-start.bytesReceived)*8/(seconds*1000),peak,(end.framesDecoded-start.framesDecoded)/seconds,
            [gaps[Math.floor(gaps.length*.95)],gaps.at(-1)],end.freezeCount-start.freezeCount,end.packetsLost-start.packetsLost,
            (end.jitterBufferDelay-start.jitterBufferDelay)*1000/(end.jitterBufferEmittedCount-start.jitterBufferEmittedCount),
            [end.frameWidth,end.frameHeight]];
        })()""")
        print(f"{engine} {codec} {width}x{height} -> {dimensions}: {rate:.0f} kb/s, peak {peak:.0f}, {decoded_fps:.1f} fps, gaps p95/max {gaps}, freezes {freezes}, lost {lost}, jitter buffer {jitter} ms", flush=True)
        if link:
            link.enabled = False
            assert link.dropped >= 3, "La pantalla no pasó por el enlace de prueba."
            hop = "bajada" if link.downlink else "subida"
            print(f"Pérdida inducida en la {hop}: {link.dropped} de {link.packets} paquetes; pico en 1 s con reenvíos y cabeceras {link.peak_bits/1000:.0f} kb/s", flush=True)
            # The native sender paces its own datagrams. The SFU has a separate retransmission queue.
            # On both hops the receiver's video bitrate is checked below.
            if not automatic and not link.downlink: assert link.peak_bits <= bitrate*1000, link.peak_bits
        if os.getenv("PRIVATECHAT_TEST_FULLHD60"): assert peak <= bitrate, peak
        assert rate > 0 and (automatic or rate <= bitrate), (engine,codec,rate)
        assert decoded_fps >= fps*.65 and gaps[0] < 150 and gaps[1] < 600, (engine,codec,decoded_fps,gaps)
        if link and link.capacity:
            moving_color = await receiver.eval("""(()=>{const v=document.querySelector('.screen-frame video');
                const ctx=document.createElement('canvas').getContext('2d');ctx.drawImage(v,0,0,32,32);
                const rgb=[0,0,0], pixels=ctx.getImageData(0,0,32,32).data;
                for(let p=0;p<pixels.length;p+=4)for(let c=0;c<3;c++)rgb[c]+=pixels[p+c];
                return rgb.map(sum=>sum/1024)})()""")
            assert all(50 < channel < 205 for channel in moving_color), moving_color
            start = time.monotonic()
            while not await receiver.eval(f"document.querySelector('.screen-frame video')?.videoWidth==={width}"):
                assert time.monotonic()-start < 110, "No recuperó la resolución elegida."
                await asyncio.sleep(.5)
            print(f"Volvió a {width}x{height} a los {time.monotonic()-start:.1f} s de restablecer la conexión",flush=True)
        if os.getenv("PRIVATECHAT_TEST_SCREEN_HEALTH"):
            assert link and link.downlink
            await receiver.foreground()
            logs="JSON.parse(localStorage.getItem('privatechat.screenHealth.v1') || '[]')"
            initial=await receiver.eval(f"{logs}.filter(r=>r.consumerId && r.server?.sfuIn?.length).at(-1)")
            stream_id=initial["producerId"]
            paused_at=int(time.time()*1000)
            await receiver.eval("document.querySelector('.screen-frame video').pause()")
            await receiver.wait("!document.querySelector('.screen-frame video').paused")
            await receiver.wait(f"{logs}.some(r=>r.at>={paused_at} && r.producerId==='{stream_id}' && r.event==='recovered' && r.counters.presented>0)")
            start=int(time.time()*1000)
            # Block RTP to this viewer, keep RTCP, ICE and chat signaling live.
            link.blackout=True
            try:
                async with asyncio.timeout(42):
                    while not await receiver.eval(f"{logs}.some(r=>r.at>={start} && r.event==='resubscribe' && r.server?.consumerId)"):
                        await asyncio.sleep(.25)
                entries=await receiver.eval(f"{logs}.filter(r=>r.at>={start})")
                incident=next(r for r in entries if r["event"] in ("decode_stalled","no_packets","first_frame_missing"))
                assert incident["server"]["keyFrameRequested"]
                assert incident["server"]["sfuIn"][0]["packetCount"]>0
                assert incident["server"]["publisher"]["counters"]["captured"]>0
                old_consumer=incident["consumerId"]
                producer=incident["producerId"]
            finally:
                link.blackout=False
            await receiver.wait(f"{logs}.some(r=>r.producerId==='{producer}' && r.consumerId && r.consumerId!=='{old_consumer}' && r.server?.consumerId===r.consumerId)")
            frames=await receiver.eval("""(async()=>{
              const v=document.querySelector('.screen-frame video');
              const next=()=>new Promise(r=>v.requestVideoFrameCallback((_,m)=>r(m.presentedFrames)));
              const a=await next(); await new Promise(r=>setTimeout(r,500));return (await next())-a;
            })()""")
            assert frames>2, frames
            print(f"PASS corte prolongado, diagnóstico correlacionado, nueva suscripción y {frames} cuadros en medio segundo",flush=True)
        if os.getenv("PRIVATECHAT_TEST_MEDIA_INTERRUPTION"):
            set_test_server_paused(server, True)
            try:
                await asyncio.sleep(.8)
                stalled = await receiver.eval("""(async()=>{
                  const video=document.querySelector('.screen-frame video');
                  const frames=()=>video.getVideoPlaybackQuality().totalVideoFrames;
                  const a=frames();await new Promise(r=>setTimeout(r,250));return a===frames();
                })()""")
                assert stalled, "La pausa del servidor no interrumpió la reproducción."
            finally:
                set_test_server_paused(server, False)
            elapsed = await receiver.eval("""(async()=>{
              const video=document.querySelector('.screen-frame video'), start=performance.now();
              await new Promise(r=>video.requestVideoFrameCallback(r));return performance.now()-start;
            })()""")
            assert elapsed < 1500, elapsed
            print(f"Recuperación tras corte de un segundo: {elapsed:.0f} ms", flush=True)
        fixture.stdin.write("red\n")
        fixture.stdin.flush()
    await receiver.wait("""(async()=>{for(const pc of testPCs){const s=await pc.getStats();
        if([...s.values()].some(r=>r.type==='inbound-rtp' && r.framesDecoded>0 &&
        s.get(r.codecId)?.mimeType==='video/""" + codec + """'))return true;}return false;})()""")
    await sender.eval("document.querySelector('.screen-frame').closest('figure').querySelector('[data-action=info]').click()")
    await sender.wait("el('stream-readings').textContent.includes('video/" + codec + "')")
    await sender.eval("el('stream-info').querySelector('[data-action=close]').click()")
    if source == "window" and codec == "AV1":
        fixture.terminate()
        await sender.wait("el('screen').getAttribute('aria-pressed')==='false'")
    else:
        await sender.click("screen")
    await receiver.wait("!document.querySelector('.screen-frame')")
    print("PASS", source, codec, status, flush=True)


async def main():
    build = Path(sys.argv[1]).resolve()
    with ExitStack() as stack:
        port = media_port()
        link = LossLink(stack, port) if os.getenv("PRIVATECHAT_TEST_MEDIA_LOSS") else None
        server = launch(stack, build, "privatechat-server.exe", {
            "PRIVATECHAT_DATABASE_URL": os.environ["PRIVATECHAT_TEST_DATABASE_URL"],
            "PRIVATECHAT_BIND":"127.0.0.1:0","PRIVATECHAT_MEDIA_IP":"127.0.0.2" if link else "127.0.0.1","PRIVATECHAT_MEDIA_ANNOUNCE":"127.0.0.1",
            "PRIVATECHAT_MEDIA_PORT":str(port),
        },stdout=subprocess.PIPE,text=True)
        url = "ws://" + server.stdout.readline().strip().split()[-1] + "/v1/chat"
        suffix = uuid.uuid4().hex[:8]
        receiver = await Window.open(stack, build, url, "watch_" + suffix)
        await receiver.eval("document.querySelector('#voice-rooms button').click();el('enter-voice').click()")
        await receiver.wait("!el('mic').disabled")
        for index, directory in enumerate(sys.argv[1:]):
            with ExitStack() as clients:
                title = f"PrivateChat capture test {index} {suffix}"
                fixture = subprocess.Popen([sys.executable, __file__, "--fixture", title],
                                           stdin=subprocess.PIPE, text=True)
                clients.callback(fixture.stdin.close)
                clients.callback(fixture.wait)
                clients.callback(fixture.terminate)
                sender = await Window.open(clients, Path(directory).resolve(), url, f"cast{index}_{suffix}")
                await sender.eval("""window.captureIssue='';const warn=console.warn;console.warn=(...a)=>{
                    if(a[0]==='Captura D3D11:') window.captureIssue=String(a[1]);warn(...a)};
                    document.querySelector('#voice-rooms button').click();el('enter-voice').click()""")
                await sender.wait("!el('screen').disabled")
                engine = "GStreamer" if (Path(directory)/"media/gst-capture/bin/privatechat-gst-screen.exe").is_file() else "FFmpeg"
                if os.getenv("PRIVATECHAT_TEST_AUTO_BITRATE"):
                    await check(sender, receiver, "H264", "window", engine, title, fixture, server, automatic=True)
                fullhd = os.getenv("PRIVATECHAT_TEST_FULLHD60")
                for source in (("window",) if fullhd else ("window", "monitor")):
                    for codec in (("H264",) if fullhd else ("H264", "AV1")):
                        await check(sender, receiver, codec, source, engine, title, fixture, server, link=link)
                await sender.click("leave-call")
                await sender.ws.close()
        await receiver.ws.close()


if __name__ == "__main__":
    if sys.argv[1] == "--fixture":
        import tkinter as tk
        import threading
        window = tk.Tk()
        window.title(sys.argv[2])
        w,h = (1920,1080) if os.getenv("PRIVATECHAT_TEST_FULLHD60") else (640,360)
        window.geometry(f"{w}x{h}")
        window.configure(bg="#df3020")
        tk.Label(window,text="PrivateChat").pack()

        from itertools import cycle
        from random import Random
        rng = Random(872)
        header = f"P6\n{w} {h}\n255\n".encode()
        images = cycle([tk.PhotoImage(data=header+rng.randbytes(w*h*3), format="PPM") for _ in range(8)])
        surface = tk.Label(window, borderwidth=0)
        detail = tk.Canvas(window,width=240,height=240,background="#252525",highlightthickness=0)
        for y in range(0,240,5):
            for x in range((y//5%2)*3,240,7):
                detail.create_rectangle(x,y,x+3,y+2,fill="#e0e0e0",outline="")
        animation = None
        def paint(command):
            global animation
            if animation is not None:
                window.after_cancel(animation)
                animation = None
            detail.place_forget()
            if command in ("motion","detail-motion"):
                surface.place(x=0,y=0,relwidth=1,relheight=1)
                interval = 1 / (60 if w==1920 else 30)
                deadline = time.monotonic()
                def advance():
                    global animation
                    nonlocal deadline
                    surface.configure(image=next(images))
                    now = time.monotonic()
                    deadline = max(deadline + interval, now)
                    animation = window.after(max(1, round((deadline-now)*1000)), advance)
                advance()
            else:
                surface.place_forget()
                colors=("#32df20","#32de20") if command=="green" else ("#df3020","#de3020")
                if w==1920:
                    # Keep DWM producing frames when the test clients cover the Tk window.
                    shades=cycle(colors)
                    def pulse():
                        global animation
                        window.configure(bg=next(shades))
                        animation=window.after(100,pulse)
                    pulse()
                else:
                    window.configure(bg=colors[0])
            if command.startswith("detail"):
                detail.place(relx=.5,rely=.5,anchor="center")
                window.tk.call("raise", str(detail))

        def change_color():
            for line in sys.stdin:
                window.after(0, paint, line.strip())

        threading.Thread(target=change_color,daemon=True).start()
        paint("red")
        window.mainloop()
    else:
        asyncio.run(main())
