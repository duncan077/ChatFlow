class VoiceGate extends AudioWorkletProcessor {
  constructor() {
    super();
    this.threshold = null; this.floor = -65;
    this.hold = 0; this.reportAt = 0; this.gain = 1;
    this.port.onmessage = e => { this.threshold = e.data; };
  }
  process(inputs, outputs) {
    const input = inputs[0]?.[0], output = outputs[0][0];
    if (!input) return true;
    let sum = 0;
    for (const sample of input) sum += sample * sample;
    const db = 10 * Math.log10(Math.max(sum / input.length, 1e-10));
    if(this.threshold === 'auto') {
      const target=Math.min(-38,Math.max(-85,db));
      this.floor+=(target-this.floor)*(target<this.floor ? .04 : (this.hold>0 ? .0001 : .002));
    }
    const cutoff=this.threshold==='auto' ? Math.min(-30,Math.max(-65,this.floor+10)) : this.threshold;
    if (cutoff === null || db >= cutoff) this.hold = sampleRate * 0.22;
    const open = this.threshold === null || this.hold > 0;
    this.hold -= input.length;
    for (let i = 0; i < input.length; i++) {
      this.gain += ((open ? 1 : 0) - this.gain) * (open ? 0.035 : 0.006);
      output[i] = input[i] * this.gain;
    }
    if (currentFrame >= this.reportAt) {
      this.port.postMessage({db,open,cutoff}); this.reportAt = currentFrame + sampleRate / 10;
    }
    return true;
  }
}
registerProcessor("voice-gate",VoiceGate);

class LoopbackPlayer extends AudioWorkletProcessor {
  constructor() {
    super(); this.chunks = []; this.offset = 0;
    this.port.onmessage = e => {
      const data = e.data;
      if (!(data instanceof ArrayBuffer) || data.byteLength < 8 || data.byteLength % 8 !== 0) return;
      if (this.chunks.length >= 10) this.chunks.splice(1, 1);
      this.chunks.push(new Float32Array(data));
    };
  }
  process(_,outputs) {
    const [left,right] = outputs[0];
    for(let i=0; i<left.length && this.chunks.length; i++) {
      const data=this.chunks[0]; left[i]=data[this.offset++]; right[i]=data[this.offset++];
      if(this.offset>=data.length){this.chunks.shift();this.offset=0;}
    }
    return true;
  }
}
registerProcessor("system-audio",LoopbackPlayer);
