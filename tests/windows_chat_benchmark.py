"""Compare reaction updates in two Windows builds using PRIVATECHAT_TEST_DATABASE_URL.

Run windows_chat_benchmark.py BASELINE_DIR CANDIDATE_DIR with a disposable database.
The candidate directory must also contain the server. Timings cover the renderer only.
"""
import asyncio
import json
import os
import statistics
import subprocess
import sys
import uuid
from contextlib import ExitStack
from pathlib import Path
from windows_calls import Window, launch

async def main():
    baseline, candidate = (Path(arg).resolve() for arg in sys.argv[1:])
    username = "bench_" + uuid.uuid4().hex[:12]
    with ExitStack() as server_stack:
        server = launch(server_stack, candidate, 'privatechat-server.exe', {
            'PRIVATECHAT_DATABASE_URL':os.environ['PRIVATECHAT_TEST_DATABASE_URL'],
            'PRIVATECHAT_BIND':'127.0.0.1:0'}, stdout=subprocess.PIPE, text=True)
        url = 'ws://' + server.stdout.readline().strip().split()[-1] + '/v1/chat'
        for label, directory in [('baseline', baseline), ('candidate', candidate)]:
            with ExitStack() as stack:
                w = await Window.open(stack, directory, url, username, register=label == 'baseline')
                await w.wait('rooms.get(selected)?.loaded')
                await w.foreground()
                result = await w.eval("""(()=>{
                    const r=rooms.get(selected), now=Date.now();
                    r.messages.clear();
                    for(let i=1;i<=100;i++) r.messages.set(i,{id:i,room:selected,author_id:account,username:'Persona',
                        body:'Mensaje de prueba '+i,sent_ms:now,request_id:String(i),reactions:null,deleted:false,edited:false});
                    renderRoom();
                    const list=el('messages'), buttons=list.querySelectorAll('.message-actions button').length;
                    let timings=[];
                    for(let i=0;i<24;i++){
                        void list.offsetHeight;
                        const start=performance.now();
                        const m={...r.messages.get(50),reactions:i%2 ? '[]' : JSON.stringify([[account,'🎉']])};
                        ChatTools.receive({type:'changed',message:m});
                        void list.offsetHeight;
                        if(i>=4) timings.push(performance.now()-start);
                    }
                    return {messages:100, closedMenuButtons:buttons, timings};
                })()""")
                timings = result.pop('timings')
                print(label, json.dumps(dict(result, samples=len(timings), medianMs=statistics.median(timings))), flush=True)
                await w.ws.close()
asyncio.run(main())
