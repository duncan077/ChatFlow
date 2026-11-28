"""Compare real Windows clients and servers. Run with an isolated benchmark MariaDB.
Legacy binaries must point gRPC at port 51692 and HTTP at port 51693 on loopback.
See the accompanying benchmark report for the build settings and workload.
"""
import asyncio
import json
import os
import socket
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.request
from contextlib import ExitStack
from pathlib import Path

import psutil
import websockets
from windows_calls import Window, free_port, launch

ROOT = Path(__file__).resolve().parents[1]
WORK = ROOT / 'target/resource-benchmark'
DB = 'privatechat-bench-db'
JANUS = 'privatechat-bench-janus'
PASSWORD = 'Local-test-pass'
DURATION = int(os.getenv('BENCH_SECONDS', '15'))
REPEATS = int(os.getenv('BENCH_REPEATS', '3'))
FLAGS = (' --use-fake-device-for-media-stream --use-fake-ui-for-media-stream'
         ' --autoplay-policy=no-user-gesture-required --disable-renderer-backgrounding'
         ' --disable-background-timer-throttling --disable-backgrounding-occluded-windows')


def sql(database, query):
    return subprocess.check_output(['docker','exec',DB,'mariadb','-uroot','-pbench-local-only',
                                    '-N',database,'-e',query],text=True).strip()


def legacy_rooms():
    if sql('legacy','SELECT COUNT(*) FROM ChatRooms') != '0':
        return
    sql('legacy',"""SET @owner=UUID();
        INSERT INTO AspNetUsers(Id,UserName,DisplayName,CreatedAt,EmailConfirmed,PhoneNumberConfirmed,
        TwoFactorEnabled,LockoutEnabled,AccessFailedCount,GlobalRole)
        VALUES(@owner,'fixture','Fixture',UTC_TIMESTAMP(),0,0,0,0,0,0);
        INSERT INTO ChatRooms(Id,Name,OwnerId,IsVoiceEnabled,IsVideoEnabled,CreatedAt) VALUES
        (UUID(),'General',@owner,0,0,UTC_TIMESTAMP()),(UUID(),'Desarrollo',@owner,0,0,UTC_TIMESTAMP()),
        (UUID(),'Musica',@owner,0,0,UTC_TIMESTAMP()),(UUID(),'Sala general',@owner,1,1,UTC_TIMESTAMP()),
        (UUID(),'Sala de equipo',@owner,1,1,UTC_TIMESTAMP());""")


async def listen(process, port):
    for _ in range(240):
        if process.poll() is not None:
            raise RuntimeError(f'Server exited {process.returncode}; see {WORK}')
        try:
            with socket.create_connection(('127.0.0.1',port),timeout=.2):
                return
        except OSError:
            await asyncio.sleep(.25)
    raise TimeoutError(port)


async def client(stack, legacy, exe, name):
    port = free_port()
    profile = stack.enter_context(tempfile.TemporaryDirectory(ignore_cleanup_errors=True))
    camera = Path(profile) / 'camera.y4m'
    shutil.copyfile(WORK / 'camera.y4m',camera)
    proc = launch(stack,exe.parent,exe.name,{
        'WEBVIEW2_USER_DATA_FOLDER':profile,
        'WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS':f'--remote-debugging-port={port}'+FLAGS+
            f' --use-file-for-fake-video-capture="{camera}"',
    },cwd=exe.parent)
    for _ in range(200):
        if proc.poll() is not None:
            raise RuntimeError(f'{exe.name} exited {proc.returncode}')
        try:
            with urllib.request.urlopen(f'http://localhost:{port}/json/list',timeout=.5) as r:
                target = next(t for t in json.load(r) if t['type']=='page')
            ws = await websockets.connect(target['webSocketDebuggerUrl'],proxy=None)
            break
        except (OSError,StopIteration):
            await asyncio.sleep(.2)
    else:
        raise RuntimeError('WebView did not start')
    w = Window(ws)
    w.pid = proc.pid
    await w.eval("""window.pcs=[];window.RTCPeerConnection=class extends RTCPeerConnection {
        constructor(...args){super(...args);pcs.push(this)}
    };window.btn=text=>[...document.querySelectorAll('button')].find(b=>b.innerText.trim()===text);
    window.room=text=>[...document.querySelectorAll('.chat-type-room-header')].find(b=>b.querySelector('.chat-type-label')?.textContent.trim()===text);
    window.fill=(e,v)=>{e.value=v;e.dispatchEvent(new Event('input',{bubbles:true}));};true""")
    # Enforce the same content viewport even when the native shells have different chrome.
    w.sequence += 1
    await ws.send(json.dumps({'id':w.sequence,'method':'Emulation.setDeviceMetricsOverride','params':{
        'width':990,'height':650,'deviceScaleFactor':1,'mobile':False}}))
    while json.loads(await ws.recv()).get('id') != w.sequence:
        pass
    if legacy:
        existing = sql('legacy',f"SELECT COUNT(*) FROM AspNetUsers WHERE UserName='{name}'") != '0'
        await w.wait("!!document.querySelector('form input[type=password]')")
        if not existing:
            await w.eval("""document.querySelector('a[href$="register"]').click()""")
            await w.wait("document.querySelectorAll('input[type=password]').length===2")
        values = [name,PASSWORD] if existing else [name,name,PASSWORD,PASSWORD]
        await w.eval("document.querySelectorAll('form input:not([type=checkbox])').forEach((e,i)=>fill(e,"+json.dumps(values)+"[i]))")
        await asyncio.sleep(.3)
        await w.eval("document.querySelector('form').requestSubmit()")
        await w.wait("!!room('General')")
        await w.eval("room('General').click()")
        await w.wait("!!document.querySelector('#chatComposerHost textarea,#chatComposerHost input')")
    else:
        existing = sql('rustchat',f"SELECT COUNT(*) FROM pc_accounts WHERE username='{name}'") != '0'
        await w.wait("!!document.getElementById('access')?.onsubmit")
        await w.eval("el('address').value='ws://127.0.0.1:51695/v1/chat';el('username').value="+json.dumps(name)+
                     ";el('password').value="+json.dumps(PASSWORD)+";el('access').requestSubmit("+
                     ("undefined" if existing else "el('access').querySelector('[value=register]')")+")")
        await w.wait("!el('chat').hidden && rooms.get(selected)?.loaded")
    return w


def snapshot(groups):
    data = {}
    for label, root in groups.items():
        procs = [psutil.Process(root)]
        procs += procs[0].children(recursive=True)
        cpu = {}; memory = 0; rss = 0; names = []
        for p in procs:
            try:
                usage = p.cpu_times()
                cpu[p.pid] = usage.user + usage.system
                mem = p.memory_info()
                memory += mem.private
                rss += mem.rss
                names.append(p.name())
            except psutil.NoSuchProcess:
                continue
        data[label] = (cpu,memory/2**20,names,rss/2**20)
    return time.perf_counter(),data


def linux_process(container, name):
    # Read the database/SFU process itself, excluding docker exec and the VM.
    cmd = 'for p in /proc/[0-9]*; do if [ "$(cat "$p/comm" 2>/dev/null)" = "'+name+'" ]; then cat "$p/stat"; awk \'/^VmRSS:/{print $2}\' "$p/status"; getconf CLK_TCK; break; fi; done'
    raw = subprocess.check_output(['docker','exec',container,'sh','-c',cmd],text=True).splitlines()
    if not raw:
        raise RuntimeError(f'{name} not running')
    fields = raw[0].split(') ',1)[1].split()
    return time.perf_counter(),(int(fields[11])+int(fields[12]))/int(raw[2]),int(raw[1])/1024


async def measure(groups, mode, interval, task=None, use_janus=False):
    others={'MariaDB':(DB,'mariadbd')}
    if use_janus: others['Janus']=(JANUS,'janus')
    before={k:linux_process(*v) for k,v in others.items()}
    samples=[snapshot(groups)]
    job=asyncio.create_task(task()) if task else None
    start=samples[0][0]
    for i in range(1,DURATION+1):
        await asyncio.sleep(max(0,start+i-time.perf_counter()))
        samples.append(snapshot(groups))
    payload=await job if job else {}
    if samples[-1][0]<time.perf_counter()-.1:
        samples.append(snapshot(groups))
    end=samples[-1][0]
    results={}
    for k in groups:
        delta=0
        for (_,a),(_,b) in zip(samples,samples[1:]):
            delta+=sum(t-a[k][0].get(pid,t) for pid,t in b[k][0].items())
        results[k]={'cpu':100*delta/(end-start),'privateMiB':statistics.median(s[1][k][1] for s in samples),
                    'processes':samples[-1][1][k][2], 'rssMiB':statistics.median(s[1][k][3] for s in samples)}
    for k,args in others.items():
        t,cpu,rss=linux_process(*args)
        t0,cpu0,rss0=before[k]
        results[k]={'cpu':100*(cpu-cpu0)/(t-t0),'rssMiB':(rss+rss0)/2}
    result={'phase':mode,'round':interval,'seconds':end-start,'groups':results,**payload}
    print(mode,interval,{k:tuple(round(v,2) for n,v in val.items() if n!='processes') for k,val in results.items()},flush=True)
    return result


async def send(w, legacy, message):
    if legacy:
        await w.eval("fill(document.querySelector('#chatComposerHost textarea,#chatComposerHost input'),"+json.dumps(message)+")")
        await w.wait("!btn('Send').disabled")
        await w.eval("btn('Send').click()")
    else:
        await w.eval("el('draft').value="+json.dumps(message)+";el('composer').requestSubmit()")


async def messages(clients, legacy, prefix):
    start=time.perf_counter()
    for n in range(DURATION*2):
        await asyncio.sleep(max(0,start+n/2-time.perf_counter()))
        await send(clients[n%2],legacy,f'{prefix}-{n:03}')
    # Confirm both directions delivered the last message through the real UI.
    for i,w in enumerate(clients):
        await w.wait("document.body.innerText.includes("+json.dumps(f'{prefix}-{DURATION*2-1-i:03}')+")")
    return {'messages':DURATION*2}


async def stats(w):
    return await w.eval("""(async()=>{const result=[];for(const pc of pcs){
        if(pc.connectionState!=='connected')continue;
        const r=await pc.getStats();for(const s of r.values())if(s.type==='inbound-rtp')
        result.push({id:s.id,kind:s.kind,codec:r.get(s.codecId)?.mimeType,packets:s.packetsReceived,
                     frames:s.framesDecoded,bytes:s.bytesReceived,w:s.frameWidth,h:s.frameHeight,fps:s.framesPerSecond});
    }return result})()""")


async def main(legacy):
    key='legacy' if legacy else 'rust'
    with ExitStack() as stack:
        if legacy:
            server=next((WORK/'ChatServer/bin/Release').rglob('ChatServer.exe'))
            exe=next((WORK/'ChatAppBlazor/bin/Release').rglob('ChatAppBlazor.exe'))
            env={'ConnectionStrings__DefaultConnection':'Server=127.0.0.1;Port=51691;Database=legacy;User=root;Password=bench-local-only',
                 'ConnectionStrings__Redis':'','ASPNETCORE_ENVIRONMENT':'Development',
                 'Jwt__Key':'bench-only-do-not-use-in-a-real-server-123456789','Jwt__Issuer':'Bench','Jwt__Audience':'Bench',
                 'Kestrel__Endpoints__Grpc__Url':'http://127.0.0.1:51692','Kestrel__Endpoints__Grpc__Protocols':'Http2',
                 'Kestrel__Endpoints__Web__Url':'http://127.0.0.1:51693','Kestrel__Endpoints__Web__Protocols':'Http1',
                 'Janus__Url':'http://127.0.0.1:51694/janus','Janus__RecreateRoomsOnStartup':'false','Janus__IceServers':'[]',
                 'Server__BaseUrl':'http://127.0.0.1:51693','Logging__LogLevel__Default':'Warning'}
            port=51692
        else:
            server=ROOT/'target/release/privatechat-server.exe'
            exe=server.with_name('privatechat-windows.exe')
            env={'PRIVATECHAT_DATABASE_URL':'mysql://root:bench-local-only@127.0.0.1:51691/rustchat','PRIVATECHAT_BIND':'127.0.0.1:51695',
                 'PRIVATECHAT_MEDIA_IP':'127.0.0.1','PRIVATECHAT_MEDIA_ANNOUNCE':'127.0.0.1','PRIVATECHAT_MEDIA_PORT':'51696','PRIVATECHAT_ICE_SERVERS':'[]'}
            port=51695
        log=stack.enter_context((WORK/(key+'-server.log')).open('w',encoding='utf-8'))
        p=launch(stack,server.parent,server.name,env,cwd=server.parent,stdout=log,stderr=log)
        await listen(p,port)
        if legacy:
            legacy_rooms()
        elif sql('rustchat','SELECT COUNT(*) FROM pc_owner') == '0':
            sql('rustchat',"""INSERT INTO pc_accounts(username,password_hash) VALUES('fixture','unused');
                INSERT INTO pc_owner(slot,account_id) VALUES(1,LAST_INSERT_ID());""")
        clients=[]
        for name in ['BenchA','BenchB']:
            clients.append(await client(stack,legacy,exe,name))
        if '--prepare' in sys.argv:
            if legacy:
                sql('legacy',"""INSERT INTO ChatRoomMembers(Id,RoomId,UserId,Role,JoinedAt,LastReadAt)
                    SELECT UUID(),r.Id,u.Id,0,UTC_TIMESTAMP(),UTC_TIMESTAMP()
                    FROM ChatRooms r CROSS JOIN AspNetUsers u WHERE u.UserName IN ('BenchA','BenchB')
                    AND NOT EXISTS (SELECT 1 FROM ChatRoomMembers m WHERE m.RoomId=r.Id AND m.UserId=u.Id);""")
            for w in clients: await w.ws.close()
            return
        groups={'A':clients[0].pid,'B':clients[1].pid,'server':p.pid}
        path=WORK/(key+'-samples.json')
        video_only = '--resume-video' in sys.argv
        rows=[r for r in json.loads(path.read_text()) if r['phase']!='video'] if video_only else []
        def save(row):
            rows.append(row);path.write_text(json.dumps(rows,indent=2),encoding='utf-8')
        prefix='b'+str(time.time_ns())
        for i,w in enumerate(clients):
            await send(w,legacy,f'{prefix}-warm-{i}')
            await clients[1-i].wait("document.body.innerText.includes("+json.dumps(f'{prefix}-warm-{i}')+")")
        print('Connected and verified both directions',flush=True)
        await asyncio.sleep(5)
        for phase in ['idle','chat','voice','video']:
            if phase == 'video' and '--through-voice' in sys.argv:
                break
            if video_only and phase in ('idle','chat'):
                continue
            if phase in ('voice','video'):
                if os.getenv('BENCH_CHAT_ONLY'): break
                for index,w in enumerate(clients):
                    if legacy and phase=='voice':
                        await w.eval("room('Sala general').click()")
                        await w.wait("!!btn('Join Call')")
                        await w.eval("btn('Join Call').click()",user_gesture=True)
                        await w.wait("!!document.querySelector('.call-controls-bar')")
                        # A red microphone button means local mute.
                        await w.eval("const mic=document.querySelector('.call-controls-bar button');if(mic.className.includes('error'))mic.click()")
                    elif legacy:
                        await w.wait("!document.querySelectorAll('.call-controls-bar button')[1].disabled")
                        await w.eval("document.querySelectorAll('.call-controls-bar button')[1].click()",user_gesture=True)
                    elif phase=='voice':
                        await w.eval("document.querySelector('#voice-rooms button').click();el('enter-voice').click()")
                        await w.wait("!el('mic').disabled && !el('call-panel').hidden")
                        await w.eval("el('mic').click()",user_gesture=True)
                    else:
                        await w.eval("el('resolution').value='1280';el('fps').value='30';el('bitrate').value='2000'")
                        await w.eval("el('camera').click()",user_gesture=True)
                    if phase=='video':
                        peer=clients[1-index]
                        for _ in range(100):
                            if any(s['kind']=='video' and s.get('frames',0)>0 for s in await stats(peer)): break
                            await asyncio.sleep(.25)
                        else:
                            detail=await w.eval("""(async()=>{const tracks=[];for(const pc of pcs)for(const s of (await pc.getStats()).values())if(s.type==='outbound-rtp')tracks.push([s.kind,s.framesEncoded,s.packetsSent,s.frameWidth,s.frameHeight]);return tracks})()""")
                            raise RuntimeError(f'Camera {index} failed. Outbound {detail}. Peer {await stats(peer)}')
                kind='audio' if phase=='voice' else 'video'
                for w in clients:
                    for _ in range(80):
                        if any(s['kind']==kind and s['packets']>0 and (kind=='audio' or s.get('frames',0)>0) for s in await stats(w)): break
                        await asyncio.sleep(.25)
                    else: raise RuntimeError('No inbound '+kind+'; '+(await w.eval('document.body.innerText'))[-900:])
                await asyncio.sleep(15 if phase == 'video' else 4)
                if video_only and phase=='voice':
                    continue
            for i in range(REPEATS):
                media=phase in ('voice','video')
                baselines=[await stats(w) for w in clients] if media else []
                row=await measure(groups,phase,i+1,(lambda: messages(clients,legacy,f'{prefix}-{i}')) if phase=='chat' else None,legacy)
                if media:
                    row['beforeRTC']=baselines
                    row['afterRTC']=[await stats(w) for w in clients]
                    for before,after in zip(baselines,row['afterRTC']):
                        prev={s['id']:s for s in before}
                        assert any(s['kind']==kind and s['packets']>prev.get(s['id'],{}).get('packets',0) and
                                   (kind=='audio' or s['frames']>prev.get(s['id'],{}).get('frames',0)) for s in after)
                save(row)
        for w in clients: await w.ws.close()


if __name__=='__main__':
    asyncio.run(main(sys.argv[1]=='legacy'))

