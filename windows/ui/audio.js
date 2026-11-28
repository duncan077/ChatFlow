import { RnnoiseWorkletNode } from "@sapphi-red/web-noise-suppressor";
let binary;
function volume(ctx, source, dest, percent) {
  const gain = ctx.createGain();
  gain.gain.value = percent / 100;
  source.connect(gain).connect(dest);
  return (value) => gain.gain.setTargetAtTime(value / 100, ctx.currentTime, 0.015);
}
export async function processVoice(stream, noise, threshold, report, percent = 100) {
  const ctx = new AudioContext({ sampleRate: 48000 });
  const output = document.getElementById("audiooutput");
  const syncOutput = () => {
    if (ctx.setSinkId && output) ctx.setSinkId(output.value || "").catch(() => {});
  };
  syncOutput();
  output?.addEventListener("change", syncOutput);
  let suppressor;
  const raw = ctx.createMediaStreamSource(stream);
  const dest = ctx.createMediaStreamDestination();
  const stop = () => {
    output?.removeEventListener("change", syncOutput);
    stream.getTracks().forEach((t) => t.stop());
    dest.stream.getTracks().forEach((t) => t.stop());
    suppressor?.destroy();
    if (ctx.state !== "closed") ctx.close().catch(() => {});
  };
  try {
    await ctx.audioWorklet.addModule("voice-worklet.js");
    if (noise) {
      await ctx.audioWorklet.addModule("rnnoise-processor.js");
      if (!binary)
        binary = fetch("rnnoise.wasm")
          .then((r) => {
            if (!r.ok) throw new Error("No se pudo cargar RNNoise.");
            return r.arrayBuffer();
          })
          .catch((e) => {
            binary = undefined;
            throw e;
          });
      suppressor = new RnnoiseWorkletNode(ctx, { maxChannels: 1, wasmBinary: await binary });
      raw.connect(suppressor);
    }
    const gate = new AudioWorkletNode(ctx, "voice-gate", { outputChannelCount: [1] });
    (suppressor || raw).connect(gate);
    const setGain = volume(ctx, gate, dest, percent);
    gate.port.onmessage = (e) => report(e.data);
    gate.port.postMessage(threshold);
    await ctx.resume();
    stream.getAudioTracks()[0].onended = () =>
      dest.stream.getAudioTracks()[0].dispatchEvent(new Event("ended"));
    return {
      track: dest.stream.getAudioTracks()[0],
      stop,
      setGain,
      cue(open) {
        if (ctx.state !== "running") return;
        const tone = ctx.createOscillator(),
          quiet = ctx.createGain();
        tone.frequency.value = open ? 700 : 440;
        quiet.gain.setValueAtTime(0.045, ctx.currentTime);
        quiet.gain.exponentialRampToValueAtTime(0.001, ctx.currentTime + 0.06);
        tone.connect(quiet).connect(ctx.destination);
        tone.start();
        tone.stop(ctx.currentTime + 0.06);
        tone.onended = () => {
          tone.disconnect();
          quiet.disconnect();
        };
      },
      threshold: (value) => gate.port.postMessage(value),
    };
  } catch (e) {
    stop();
    throw e;
  }
}

export async function systemAudio(onFailure, windowId, percent = 100) {
  const invoke = window.__TAURI__.core.invoke,
    id = crypto.randomUUID();
  let ctx,
    dest,
    stopped = false;
  const close = () => {
    if (stopped) return;
    stopped = true;
    dest?.stream.getTracks().forEach((t) => t.stop());
    invoke("stop_loopback", { id }).catch(() => {});
    ctx?.close().catch(() => {});
  };
  try {
    const rate = await invoke("start_loopback", { id, windowId });
    ctx = new AudioContext({ sampleRate: rate });
    await ctx.audioWorklet.addModule("voice-worklet.js");
    const node = new AudioWorkletNode(ctx, "system-audio", {
      numberOfInputs: 0,
      outputChannelCount: [2],
    });
    dest = ctx.createMediaStreamDestination();
    const setGain = volume(ctx, node, dest, percent);
    await ctx.resume();
    (async () => {
      try {
        while (!stopped) {
          const bytes = await invoke("loopback_frame", { id });
          if (!stopped) node.port.postMessage(bytes, [bytes]);
        }
      } catch (e) {
        if (!stopped) onFailure(String(e));
        close();
      }
    })();
    return { track: dest.stream.getAudioTracks()[0], stop: close, setGain };
  } catch (e) {
    close();
    throw e;
  }
}
