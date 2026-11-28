"""End-to-end gallery and SFU subscription checks using three WebView2 clients.

Use the disposable database and Windows build directory described in windows_calls.py.
"""
import asyncio
import json
import os
import subprocess
import sys
import uuid
from contextlib import ExitStack
from pathlib import Path
from windows_calls import Window, launch, media_port


async def talk_pointer(window, pressed):
    x,y = await window.eval("""(()=>{const button=el('talk');button.scrollIntoView({block:'nearest'});
        const r=button.getBoundingClientRect();return [r.x+r.width/2,r.y+r.height/2]})()""")
    window.sequence += 1
    await window.ws.send(json.dumps({"id":window.sequence,"method":"Input.dispatchMouseEvent",
        "params":{"type":"mousePressed" if pressed else "mouseReleased","button":"left","buttons":1 if pressed else 0,
            "x":x,"y":y,"clickCount":1}}))
    while True:
        response = json.loads(await asyncio.wait_for(window.ws.recv(), 10))
        if response.get("id") == window.sequence:
            assert "error" not in response, response
            return


async def main():
    directory = Path(sys.argv[1]).resolve()
    with ExitStack() as stack:
        server = launch(stack, directory, "privatechat-server.exe", {
            "PRIVATECHAT_DATABASE_URL": os.environ["PRIVATECHAT_TEST_DATABASE_URL"],
            "PRIVATECHAT_BIND": "127.0.0.1:0", "PRIVATECHAT_MEDIA_IP": "127.0.0.1",
            "PRIVATECHAT_MEDIA_ANNOUNCE": "127.0.0.1", "PRIVATECHAT_MEDIA_PORT": str(media_port()),
        }, stdout=subprocess.PIPE, text=True)
        address = server.stdout.readline().strip().removeprefix("PrivateChat listening on ")
        url = f"ws://{address}/v1/chat"
        suffix=uuid.uuid4().hex[:7]
        a,b,c = [await Window.open(stack,directory,url,prefix+suffix) for prefix in ["viewer_","camB_","camC_"]]
        await b.eval("""const portrait=document.createElement('canvas');portrait.width=portrait.height=128;
            const ctx=portrait.getContext('2d');ctx.fillStyle='#286bad';ctx.fillRect(0,0,128,128);
            sendCommand({type:'profile',display_name:'',avatar_png:portrait.toDataURL('image/png').split(',')[1],avatar_url:null})""")
        await b.wait("el('avatar').querySelector('img')?.naturalWidth===128")
        for w in (a,b,c):
            await w.eval("document.querySelector('#voice-rooms button').click()")
            await w.click("enter-voice")
            await w.wait("!el('camera').disabled && !el('call-panel').hidden")
        for w in (b,c):
            await w.click("camera")
            await w.wait("el('camera').getAttribute('aria-pressed')==='true'")
        await a.wait("[...el('call-media').querySelectorAll('video')].filter(v=>v.videoWidth>0).length===2")
        await c.wait("[...el('call-media').querySelectorAll('video')].filter(v=>v.videoWidth>0).length===2")
        await b.eval("""el('noise').checked=false;
            const acquire=navigator.mediaDevices.getUserMedia.bind(navigator.mediaDevices);
            navigator.mediaDevices.getUserMedia=async options=>{
              if(!options.audio)return acquire(options);
              const ctx=new AudioContext(), dest=ctx.createMediaStreamDestination(), tone=ctx.createOscillator();
              window.toneGain=ctx.createGain();tone.connect(toneGain).connect(dest);tone.start();
              await ctx.resume();return dest.stream;
            }""")
        await b.foreground()
        await b.eval("""el('ptt').click();
            window.pttKey=type=>el('talk').dispatchEvent(new KeyboardEvent(type,{code:'KeyV',key:'v',bubbles:true}));
            pttKey('keydown');pttKey('keyup')""")
        await b.wait("testPCs.some(pc=>pc.getSenders().some(s=>s.track?.kind==='audio' && !s.track.enabled)) && !el('mic').disabled")
        assert await b.eval("el('mic').getAttribute('aria-pressed')==='false'")
        await b.eval("pttKey('keydown')")
        await b.wait("el('mic').getAttribute('aria-pressed')==='true' && el('talk').getAttribute('aria-pressed')==='true'")
        await a.received("audio")
        for viewer in (a,b):
            await viewer.wait("""[...document.querySelectorAll('#voice-rooms .voice-person.is-speaking')].some(row=>
                row.querySelector('.voice-person-name').textContent.startsWith('camB_') &&
                getComputedStyle(row).boxShadow.includes('inset') && getComputedStyle(row).backgroundColor!=='rgba(0, 0, 0, 0)')""")
        await b.eval("pttKey('keyup')")
        for viewer in (a,b):
            await viewer.wait("!document.querySelector('.voice-person.is-speaking')")
        await b.click("mic")  # Disconnect the warmed microphone before trying the on-screen button.
        await a.wait("!el('call-media').querySelector('audio')")
        await b.wait("!el('mic').disabled")
        await talk_pointer(b, True)
        try:
            await b.wait("el('mic').getAttribute('aria-pressed')==='true'")
            await a.wait("!!document.querySelector('#voice-rooms .voice-person.is-speaking')")
        finally:
            await talk_pointer(b, False)
        await b.wait("el('mic').getAttribute('aria-pressed')==='false'")
        await b.click("ptt")
        await a.wait("!el('call-media').querySelector('audio')")
        await b.click("mic")
        await a.received("audio")
        await b.eval("toneGain.gain.value=0")
        await a.foreground()
        await a.eval("""window.card=user=>[...el('call-media').querySelectorAll('figure:not(.hidden-stream)')].find(f=>f.querySelector('figcaption').textContent.startsWith(user));
            window.tile=user=>[...el('call-media').querySelectorAll('.hidden-stream')].find(f=>f.querySelector('strong').textContent.startsWith(user));
            window.row=user=>[...el('stream-list').children].find(li=>li.dataset.stream.endsWith('/camera') && li.textContent.startsWith(user));
            el('streams-panel').open=true;row('camB_').querySelector('[data-action=info]').click()""")
        await a.wait("!el('stream-info').hidden && el('stream-info').closest('figure')===card('camB_') && el('stream-readings').textContent.toLowerCase().includes('video/') && el('stream-readings').textContent.includes('kb/s') && /UDP|TCP/.test(el('stream-readings').textContent)")
        await a.eval("""el('stream-info').querySelector('[data-action=close]').click();
            if(!el('stream-info').hidden || el('stream-info').closest('figure')) throw Error('El overlay de estadísticas siguió abierto');
            const later=row('camB_').querySelector('[data-action=later]');
            const earlier=row('camB_').querySelector('[data-action=earlier]');
            window.oldOrder=card('camB_').style.order;(later.disabled ? earlier:later).click()""")
        await a.wait("oldOrder!==card('camB_').style.order")
        await a.eval("""const dt=new DataTransfer();card('camB_').querySelector('.stream-name').dispatchEvent(new DragEvent('dragstart',{dataTransfer:dt,bubbles:true}));
            card('camC_').dispatchEvent(new DragEvent('drop',{dataTransfer:dt,bubbles:true}))""")
        await a.wait("oldOrder===card('camB_').style.order")
        await a.eval("card('camB_').querySelector('[data-action=focus]').click()")
        await a.wait("card('camB_').classList.contains('featured') && card('camC_').getBoundingClientRect().top>=card('camB_').getBoundingClientRect().bottom")
        await a.eval("card('camB_').querySelector('[data-action=expand]').click()",user_gesture=True)
        await a.wait("document.fullscreenElement===card('camB_') && card('camB_').querySelector('video').getBoundingClientRect().height>innerHeight*.75")
        await a.eval("document.exitFullscreen()")
        await a.eval("el('expand-gallery').click()",user_gesture=True)
        await a.wait("document.fullscreenElement===el('call-media')")
        await a.eval("el('call-media').querySelector('.exit-gallery').click()")
        await a.wait("!document.fullscreenElement")
        await a.eval("""const track=card('camB_').querySelector('video').srcObject.getVideoTracks()[0];
            const receiver=testPCs.flatMap(pc=>pc.getReceivers()).find(r=>r.track===track);
            window.bytes=async()=>[...(await receiver.getStats()).values()].find(s=>s.type==='inbound-rtp')?.bytesReceived || 0;
            card('camB_').querySelector('[data-action=hide]').click()""")
        await a.wait("!card('camB_') && tile('camB_')?.querySelector('.avatar img')?.naturalWidth===128 && !tile('camB_').querySelector('video') && card('camC_').querySelector('video').videoWidth>0")
        await c.eval("""window.remoteB=[...el('call-media').querySelectorAll('figure')].find(f=>f.textContent.startsWith('camB_')).querySelector('video');
            window.seen=remoteB.currentTime""")
        await c.wait("remoteB.currentTime>seen && remoteB.isConnected")
        await a.eval("""(async()=>{await new Promise(r=>setTimeout(r,500));const before=await bytes();
            await new Promise(r=>setTimeout(r,800));if(await bytes()>before)throw Error('Llegaron paquetes de la cámara oculta.');})()""")
        await a.wait("!!el('call-media').querySelector('audio') && [...el('stream-list').children].some(l=>l.dataset.stream.endsWith('/microphone'))")
        await a.eval("[...el('stream-list').children].find(l=>l.dataset.stream.endsWith('/microphone')).querySelector('[data-action=info]').click()")
        await a.wait("el('stream-readings').textContent.toLowerCase().includes('audio/opus')")
        await a.eval("el('stream-info').querySelector('[data-action=close]').click()")
        await b.eval("el('resolution').value='1280';el('apply-quality').click()")
        await b.wait("!el('apply-quality').disabled && el('camera').getAttribute('aria-pressed')==='true'")
        await c.wait("[...el('call-media').querySelectorAll('figure')].find(f=>f.textContent.startsWith('camB_'))?.querySelector('video').videoWidth===1280")
        await a.wait("!card('camB_') && row('camB_') && !row('camB_').querySelector('input').checked")
        await a.eval("el('streams-panel').open=false;tile('camB_').querySelector('[data-action=show]').click()")
        await a.wait("card('camB_')?.querySelector('video').videoWidth===1280")
        await b.eval("""el('bitrate').value='2000';el('apply-quality').click()""")
        await b.wait("testPCs.flatMap(pc=>pc.getSenders()).some(s=>s.track?.kind==='video' && s.getParameters().encodings[0].maxBitrate===2000000)")
        await b.eval("""[...el('call-media').querySelectorAll('figure')].find(f=>f.textContent.startsWith('Tu ')).querySelector('[data-action=hide]').click()""")
        await b.wait("!!el('call-media').querySelector('figure[hidden]') && el('camera').getAttribute('aria-pressed')==='true'")
        await c.wait("remoteB.isConnected || [...el('call-media').querySelectorAll('video')].some(v=>v.videoWidth===1280)")
        await b.eval("""document.querySelector('.hidden-stream [data-action=show]').click()""")
        await b.eval("el('streams-panel').open=true;[...el('stream-list').children].find(l=>l.textContent.startsWith('Vos')).querySelector('[data-action=info]').click()")
        await b.wait("el('stream-direction').textContent.includes('Envío') && el('stream-readings').textContent.includes('kb/s')")
        for w in (a,b,c):
            await w.click("leave-call")
            await w.ws.close()
        print("PASS personal subscriptions, stopped inbound traffic, independent viewer, republish, WebRTC stats, drag, reorder, focus and fullscreen")

if __name__=="__main__":
    asyncio.run(main())
