// Les images en direct de la page Canaux (`/api/pictures`) : un seul lien pour les invités et les
// retours. Chaque message : la case (0 à 3 l'invité du canal, 4 à 7 son retour), puis un JPEG ; on
// répond à chaque image dessinée, pour que le serveur ne prenne jamais d'avance sur la page. Le lien
// n'est ouvert que tant qu'une image est à l'écran.
import { useEffect, useRef, useState } from 'react';

type Draw = (b: ImageBitmap) => void;
const views = new Map<number, Set<Draw>>();
let ws: WebSocket | null = null;
let retry: ReturnType<typeof setTimeout> | undefined;

const wanted = () => views.size > 0 && document.visibilityState === 'visible';

function sync() {
  clearTimeout(retry);
  if (!wanted()) {
    ws?.close();
    ws = null;
    return;
  }
  if (ws) return;
  const w = new WebSocket(`${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/api/pictures`);
  ws = w;
  w.binaryType = 'arraybuffer';
  w.onmessage = async (e) => {
    const m = new Uint8Array(e.data as ArrayBuffer);
    try {
      const b = await createImageBitmap(new Blob([m.subarray(1)], { type: 'image/jpeg' }));
      views.get(m[0])?.forEach((draw) => draw(b));
      b.close();
    } catch {
      // Une image illisible : la suivante arrive.
    }
    if (w.readyState === WebSocket.OPEN) w.send('');
  };
  w.onclose = () => {
    if (ws !== w) return;
    ws = null;
    retry = setTimeout(sync, 1500);
  };
}
document.addEventListener('visibilitychange', sync);

/** L'image d'une case, en direct ; `false` à `onLive` quand plus rien n'arrive depuis 2 s. */
export function LivePicture({ slot, onLive }: { slot: number; onLive: (live: boolean) => void }) {
  const ref = useRef<HTMLCanvasElement>(null);
  const [live, setLive] = useState(false);
  useEffect(() => {
    let last = 0;
    let on = false;
    const set = (v: boolean) => {
      if (v === on) return;
      on = v;
      setLive(v);
      onLive(v);
    };
    const draw: Draw = (b) => {
      const c = ref.current;
      if (!c) return;
      if (c.width !== b.width || c.height !== b.height) {
        c.width = b.width;
        c.height = b.height;
      }
      c.getContext('2d', { alpha: false })?.drawImage(b, 0, 0);
      last = Date.now();
      set(true);
    };
    const mine = views.get(slot) ?? new Set<Draw>();
    mine.add(draw);
    views.set(slot, mine);
    sync();
    const t = setInterval(() => Date.now() - last > 2000 && set(false), 500);
    return () => {
      clearInterval(t);
      mine.delete(draw);
      if (!mine.size) views.delete(slot);
      // D'une page à l'autre, le lien reste s'il ressert aussitôt.
      setTimeout(sync, 0);
      if (on) onLive(false);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [slot]);
  return <canvas ref={ref} className={live ? '' : 'cl-hide'} draggable={false} />;
}
