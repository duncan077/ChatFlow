"""Verify voice presence and server-authorized moderation from outside the call.
Use a disposable MariaDB and pass the directory containing the Windows binaries.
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


async def drag_participant(window):
    # Drive the actual hit targets with mouse input through WebView2.
    start, end = await window.eval("""[person(0),branch(1).querySelector('button')].map(node=>{
        node.scrollIntoView({block:'nearest'});
        const rect=node.getBoundingClientRect();
        const x=rect.left+rect.width/2,y=rect.top+rect.height/2;
        if (!node.contains(document.elementFromPoint(x,y))) throw Error('El puntero no alcanza '+node.textContent);
        return [x,y];
    })""")
    events = [("mouseMoved", start, 0), ("mousePressed", start, 1)]
    for step in range(1, 9):
        point = [a + (b - a) * step / 8 for a, b in zip(start, end)]
        events.append(("mouseMoved", point, 1))
    events.extend([("mouseMoved", end, 1), ("mouseReleased", end, 0)])
    pending = set()
    for kind, (x, y), buttons in events:
        window.sequence += 1
        pending.add(window.sequence)
        params = {"type":kind, "x":x, "y":y, "buttons":buttons}
        if kind != "mouseMoved":
            params.update(button="left", clickCount=1)
        await window.ws.send(json.dumps({"id":window.sequence, "method":"Input.dispatchMouseEvent", "params":params}))
        await asyncio.sleep(.04)
    while pending:
        response = json.loads(await asyncio.wait_for(window.ws.recv(), 10))
        if response.get("id") in pending:
            if "error" in response:
                raise RuntimeError(response["error"])
            pending.remove(response["id"])


async def main():
    directory = Path(sys.argv[1]).resolve()
    with ExitStack() as stack:
        server = launch(stack, directory, "privatechat-server.exe", {
            "PRIVATECHAT_DATABASE_URL": os.environ["PRIVATECHAT_TEST_DATABASE_URL"],
            "PRIVATECHAT_BIND":"127.0.0.1:0", "PRIVATECHAT_MEDIA_IP":"127.0.0.1",
            "PRIVATECHAT_MEDIA_ANNOUNCE":"127.0.0.1", "PRIVATECHAT_MEDIA_PORT":str(media_port()),
        }, stdout=subprocess.PIPE, text=True)
        url = "ws://"+server.stdout.readline().strip().removeprefix("PrivateChat listening on ")+"/v1/chat"
        suffix=uuid.uuid4().hex[:8]
        owner=os.environ.get("PRIVATECHAT_TEST_OWNER")
        admin=await Window.open(stack,directory,url,owner or "owner_"+suffix,register=not owner)
        speaker="peer_"+suffix
        b=await Window.open(stack,directory,url,speaker)
        init="""window.branch=i=>document.querySelectorAll('.voice-branch')[i];
            window.person=i=>branch(i).querySelector('.voice-person');
            window.context=i=>person(i).dispatchEvent(new MouseEvent('contextmenu',{bubbles:true,cancelable:true,clientX:80,clientY:130}));
            window.op=name=>el('voice-actions').querySelector('[data-operation="'+name+'"]');"""
        await admin.eval(init)
        await b.eval("document.querySelector('#voice-rooms button').click()")
        await b.click("enter-voice")
        await admin.wait("person(0)?.dataset.movable==='true' && el('call-panel').hidden")
        await admin.eval("branch(0).querySelector('.voice-fold').click()")
        await admin.wait("branch(0).querySelector('ul').hidden")
        await admin.eval("branch(0).querySelector('.voice-fold').click()")
        await b.eval("""(async()=>{const canvas=document.createElement('canvas');canvas.width=canvas.height=8;
            canvas.getContext('2d').fillRect(0,0,8,8);
            await rpc({type:'profile',display_name:'Invitado QA',avatar_png:canvas.toDataURL().split(',')[1]});})()""")
        await admin.wait("person(0)?.textContent.includes('Invitado QA') && person(0).querySelector('img')?.naturalWidth===8")
        c=await Window.open(stack,directory,url,"viewer_"+suffix)
        await c.eval(init)
        await c.wait("person(0)?.textContent.includes('Invitado QA') && person(0).dataset.movable==='false'")
        await c.eval("context(0)")
        await c.wait("!el('voice-actions').hidden && !op('move')")
        await c.eval("""const origin=rooms.get(Number(branch(0).dataset.room));sendCommand({type:'moderate_voice',room:origin.id,
            account:origin.people[0].account,operation:'move',destination:Number(branch(1).dataset.room)})""")
        await c.wait("el('notice').textContent.includes('Permisos insuficientes')")
        other=await Window.open(stack,directory,url,speaker,register=False)
        await other.eval("document.querySelector('#voice-rooms button').click()")
        await other.click("enter-voice")
        await other.wait("!el('mic').disabled && !el('call-panel').hidden")
        await admin.wait("branch(0).querySelector('.call-count').textContent==='1' && branch(0).querySelectorAll('.voice-person').length===1")
        await other.click("leave-call")
        await admin.eval("context(0);op('mute').click()")
        await b.wait("el('mic').disabled")
        await admin.wait("person(0).textContent.includes('Silenciado')")
        await admin.eval("context(0);op('unmute').click()")
        await b.wait("!el('mic').disabled")
        await admin.wait("!person(0).textContent.includes('Silenciado')")
        await admin.foreground()
        await drag_participant(admin)
        await b.wait("el('call-title').textContent.includes('Sala de equipo') && !el('mic').disabled")
        await c.wait("!person(0) && !!person(1) && !document.querySelector('#rooms .voice-people')")
        await admin.eval("context(1);op('move').click()")
        await b.wait("el('call-title').textContent.includes('Sala general') && !el('mic').disabled")
        await admin.wait("!!person(0)")
        await admin.eval("sendCommand({type:'set_rank',username:"+json.dumps("viewer_"+suffix)+",rank:1})")
        await c.wait("person(0).dataset.movable==='true'")
        await c.eval("context(0);op('disconnect').click()")
        await b.wait("el('call-panel').hidden")
        await admin.wait("!person(0) && !person(1) && el('call-panel').hidden")
        for w in (admin,b,c,other):
            await w.ws.close()
        print("PASS voice-only presence, live avatar, multi-device, late join, permissions, context menu and drag between rooms")

if __name__=="__main__":
    asyncio.run(main())
