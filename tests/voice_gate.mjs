import { readFileSync } from "node:fs";
import vm from "node:vm";
import assert from "node:assert/strict";
let Gate;
const context = {
  AudioWorkletProcessor: class { port={postMessage(){}}; },
  registerProcessor(name,processor) { if(name==="voice-gate") Gate=processor; },
  sampleRate:48000, currentFrame:0, Float32Array,
};
vm.runInNewContext(readFileSync(new URL("../windows/ui/voice-worklet.js",import.meta.url),"utf8"),context);
const gate = new Gate();
const signal=(amplitude,blocks)=>{
  let last;
  for(let i=0;i<blocks;i++){
    const input=new Float32Array(128).fill(amplitude);
    const output=new Float32Array(128);
    gate.process([[input]],[[output]]);context.currentFrame+=128;last=output[127];
  }
  return last;
};
gate.port.onmessage({data:-36});
assert.ok(signal(0.003,120)<0.00001);
assert.ok(signal(0.1,5)>0.09);
assert.ok(signal(0.003,5)>0.002);
assert.ok(signal(0.003,140)<0.00001);
gate.port.onmessage({data:-65});
assert.ok(signal(0.003,5)>0.002);
gate.port.onmessage({data:null});
assert.ok(signal(0.0001,150)>0.00009);
gate.port.onmessage({data:"auto"});
assert.ok(signal(.0003,300)<.00001);
assert.ok(signal(.08,10)>.07);
console.log("PASS adaptive threshold, adjustable threshold, release delay and bypass");
