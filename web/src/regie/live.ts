// Le lien avec le serveur (`/api/ws`) : l'état à chaque changement, les niveaux, l'intercom
// intégré (PCM 16 bits 48 kHz mono dans les deux sens), la signalisation de l'Off.
import { create } from 'zustand';
import type { State } from './types';

interface Live {
  s: State | null;
  levels: number[];
  talking: boolean[];
  online: boolean;
}

export const useLive = create<Live>(() => ({ s: null, levels: [-90, -90, -90, -90], talking: [false, false, false, false], online: false }));

type Handler = (m: Record<string, unknown>) => void;
const handlers = new Set<Handler>();
/** Les messages de l'Off (`off-offer`, `off-ice`, `off-state`, `off-error`). */
export function onMessage(h: Handler): () => void {
  handlers.add(h);
  return () => handlers.delete(h);
}

let ws: WebSocket | null = null;
let pcmSink: ((b: ArrayBuffer) => void) | null = null;

export function send(v: unknown) {
  if (ws?.readyState === WebSocket.OPEN) ws.send(JSON.stringify(v));
}

export function sendPcm(b: ArrayBuffer) {
  if (ws?.readyState === WebSocket.OPEN) ws.send(b);
}

export function onPcm(f: ((b: ArrayBuffer) => void) | null) {
  pcmSink = f;
}

export function connect() {
  const url = `${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/api/ws`;
  const w = new WebSocket(url);
  w.binaryType = 'arraybuffer';
  ws = w;
  w.onopen = () => useLive.setState({ online: true });
  w.onmessage = (e) => {
    if (typeof e.data !== 'string') {
      pcmSink?.(e.data as ArrayBuffer);
      return;
    }
    const m = JSON.parse(e.data) as Record<string, unknown>;
    if (m.t === 'state') useLive.setState({ s: m as unknown as State });
    else if (m.t === 'lv') useLive.setState({ levels: m.v as number[], talking: m.talk as boolean[] });
    else handlers.forEach((h) => h(m));
  };
  w.onclose = () => {
    useLive.setState({ online: false });
    if (ws === w) setTimeout(connect, 1500);
  };
}
