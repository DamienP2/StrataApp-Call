// L'intercom intégré (réglage « Intégré ») : le micro de la régie part vers les canaux à qui elle
// parle, et elle entend ceux qu'elle écoute. PCM 16 bits, 48 kHz, mono, par le WebSocket.
import { onPcm, sendPcm } from './live';

let ctx: AudioContext | null = null;
let micNode: ScriptProcessorNode | null = null;
let stream: MediaStream | null = null;
let play: Float32Array[] = [];
let talking = false;

async function audio(): Promise<AudioContext> {
  if (!ctx) {
    ctx = new AudioContext({ sampleRate: 48000 });
    const out = ctx.createScriptProcessor(1024, 0, 1);
    out.onaudioprocess = (e) => {
      const o = e.outputBuffer.getChannelData(0);
      let i = 0;
      while (i < o.length && play.length) {
        const b = play[0];
        const k = Math.min(b.length, o.length - i);
        o.set(b.subarray(0, k), i);
        i += k;
        if (k < b.length) play[0] = b.subarray(k);
        else play.shift();
      }
      o.fill(0, i);
      if (play.length > 20) play = play.slice(-5);
    };
    out.connect(ctx.destination);
    onPcm((b) => {
      const s = new Int16Array(b);
      const f = new Float32Array(s.length);
      for (let i = 0; i < s.length; i++) f[i] = s[i] / 32768;
      play.push(f);
    });
  }
  if (ctx.state === 'suspended') await ctx.resume();
  return ctx;
}

/** Ouvre le son (écoute) ; le micro ne s'ouvre qu'en parlant. */
export async function listen() {
  await audio();
}

export async function talk(on: boolean) {
  talking = on;
  const c = await audio();
  if (!on || micNode) return;
  stream = await navigator.mediaDevices.getUserMedia({ audio: { echoCancellation: true, noiseSuppression: true, channelCount: 1 } });
  const src = c.createMediaStreamSource(stream);
  micNode = c.createScriptProcessor(1024, 1, 1);
  micNode.onaudioprocess = (e) => {
    if (!talking) return;
    const x = e.inputBuffer.getChannelData(0);
    const b = new Int16Array(x.length);
    for (let i = 0; i < x.length; i++) b[i] = Math.max(-1, Math.min(1, x[i])) * 32767;
    sendPcm(b.buffer);
  };
  src.connect(micNode);
  micNode.connect(c.destination);
}
