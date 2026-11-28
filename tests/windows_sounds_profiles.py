"""Exercise the soundboard and saved accounts on desktop and the shared mobile UI.
Use a disposable MariaDB and pass the directory containing the compiled executables.
"""
import asyncio
import io
import json
import math
import os
import struct
import subprocess
import sys
import uuid
import wave
import base64
from pathlib import Path
from contextlib import ExitStack
from windows_calls import Window, launch, media_port


async def join(window):
    await window.eval("document.querySelector('#voice-rooms button').click();el('enter-voice').click()", user_gesture=True)
    await window.wait("!el('call-panel').hidden && !el('mic').disabled")


async def main():
    directory = Path(sys.argv[1]).resolve()
    with ExitStack() as stack:
        server = launch(stack, directory, "privatechat-server.exe", {
            "PRIVATECHAT_DATABASE_URL": os.environ["PRIVATECHAT_TEST_DATABASE_URL"],
            "PRIVATECHAT_BIND": "127.0.0.1:0", "PRIVATECHAT_MEDIA_IP":"127.0.0.1",
            "PRIVATECHAT_MEDIA_ANNOUNCE":"127.0.0.1","PRIVATECHAT_MEDIA_PORT":str(media_port()),
        }, stdout=subprocess.PIPE, text=True)
        url = "ws://"+server.stdout.readline().strip().removeprefix("PrivateChat listening on ")+"/v1/chat"
        suffix = uuid.uuid4().hex[:8]
        owner = os.environ.get("PRIVATECHAT_TEST_OWNER")
        a = await Window.open(stack,directory,url,owner or "sound_"+suffix,register=not owner)
        username = "listener_"+suffix
        b = await Window.open(stack,directory,url,username,mobile_web=True)
        for win in (a,b):
            await win.eval("""window.plays=0; const startSound=AudioBufferSourceNode.prototype.start;
                AudioBufferSourceNode.prototype.start=function(...args){
                  if(this.context instanceof AudioContext && this.buffer?.getChannelData(0).some(x=>x>.1)) plays++;
                  return startSound.apply(this,args);
                };""")
            await join(win)
            await win.eval("el('sound-panel').open=true")
        await a.wait("!el('sound-upload').hidden")
        assert await b.eval("el('sound-upload').hidden")
        buf = io.BytesIO()
        with wave.open(buf, "wb") as wav:
            wav.setparams((1,2,16000,0,'NONE',''))
            wav.writeframes(b''.join(struct.pack("<h",int(9000*math.sin(i/8))) for i in range(8000)))
        raw = json.dumps(base64.b64encode(buf.getvalue()).decode())
        upload = """(async()=>{el('sound-upload').open=true;el('sound-name').value='Campana';
            const c=document.createElement('canvas');c.width=c.height=24;c.getContext('2d').fillRect(1,1,22,22);
            const icon=new DataTransfer();icon.items.add(new File([await new Promise(r=>c.toBlob(r))],'icon.png',{type:'image/png'}));
            el('sound-image').files=icon.files;
            const f=new DataTransfer();f.items.add(new File([Uint8Array.from(atob("""+raw+"""),x=>x.charCodeAt(0))],'clip.wav',{type:'audio/wav'}));
            el('sound-file').files=f.files;el('sound-form').requestSubmit();})()"""
        await b.eval(upload)
        await b.wait("el('sound-feedback').textContent.includes('permiso')")
        await a.eval(upload)
        await a.wait("el('sound-feedback').textContent==='Sonido guardado.'")
        await b.wait("!!el('sound-list').querySelector('button img')")
        await b.eval("el('sound-list').querySelector('button').click()", user_gesture=True)
        for win in (a,b):
            await win.wait("plays===1 && !!el('sound-floats').querySelector('img')")
        await b.eval("document.querySelector('.sound-mute input').click()")
        await b.wait("!!document.querySelector('.sound-mute input:checked:not(:disabled)')")
        await a.eval("el('sound-list').querySelector('button').click()")
        await a.wait("plays===2")
        await b.wait("!el('sound-floats').childElementCount")
        assert await b.eval("plays===1")
        await b.eval("el('sound-list').querySelector('button').click()")
        await b.wait("plays===2")
        await a.wait("plays===3")
        await b.click("leave-call")
        await join(b)
        await b.wait("!!document.querySelector('.sound-mute input:checked')")
        await b.eval("document.querySelector('.sound-mute input').click()")
        await b.wait("!!document.querySelector('.sound-mute input:not(:checked):not(:disabled)')")
        await a.eval("el('sound-list').querySelector('button').click()")
        await b.wait("plays===3")
        for win in (a,b):
            await win.click("switch-profile")
            await win.wait("!el('login').hidden && !!el('saved-profiles').querySelector('button:not(:disabled)')")
            await win.eval("location.reload()")
            await win.wait("!!document.querySelector('#saved-profiles button')")
            await win.eval("document.querySelector('#saved-profiles button').click()")
            await win.wait("!el('chat').hidden && el('password').value===''")
        # Simulate presenting an expired credential, then check the retained login fields.
        await b.eval("Profiles.save({...credentials, token:'0'.repeat(64)})")
        await b.click("switch-profile")
        await b.wait("el('chat').hidden && !!el('saved-profiles').querySelector('button:not(:disabled)')")
        await b.eval("el('saved-profiles').querySelector('button').click()")
        await b.wait("el('login-status').textContent.includes('venció') && el('saved-profiles').textContent.includes('Iniciar sesión')")
        assert await b.eval("el('username').value") == username
        assert await b.eval("el('address').value") == url
        # Keep two accounts in the same installation and return to the original one.
        original = await a.eval("el('identity').textContent")
        await a.click("switch-profile")
        await a.wait("!el('login').hidden && !el('access').querySelector('[type=submit]').disabled")
        await a.eval("el('username').value="+json.dumps(username)+";el('password').value='Local-test-pass';el('access').requestSubmit()")
        await a.wait("!el('chat').hidden && el('identity').textContent==="+json.dumps(username))
        await a.click("switch-profile")
        await a.wait("el('saved-profiles').querySelectorAll('button').length===2")
        await a.eval("[...el('saved-profiles').querySelectorAll('button')].find(b=>b.querySelector('strong').textContent==="+json.dumps(original)+").click()")
        await a.wait("!el('chat').hidden && el('identity').textContent==="+json.dumps(original))
        await a.click("logout")
        await a.wait("el('chat').hidden && el('saved-profiles').textContent.includes('Iniciar sesión')")
        await a.ws.close()
        await b.ws.close()
        print("OK: upload, remote playback and icon, persistent selective mute, profile reload, expiry and logout.")


if __name__ == "__main__":
    asyncio.run(main())
