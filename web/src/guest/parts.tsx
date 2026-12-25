// Les pièces de la page de l'invité : bandeau, cartes du test, vumètre, volume, son d'essai.
import { useEffect, useRef, type ReactNode } from 'react';
import { Check as Tick, ChevronDown, type LucideIcon } from 'lucide-react';

export type Check = 'ok' | 'warn' | 'fail';

export function hm(ms: number): string {
  const d = new Date(ms);
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}

/** Le bandeau, comme dans Strata : l'émission, le logo au centre, l'invité. */
export function Top({ show, air, name }: { show: string; air: number | null; name: string }) {
  return (
    <div className="g-top">
      <span className="g-who">
        <b>{show}</b> {air ? hm(air) : ''}
      </span>
      <span className="g-brand">
        <img src="./favicon.svg" width={24} height={24} alt="" />
        <b>Strata</b> Call
      </span>
      <span className="g-who r">{name}</span>
    </div>
  );
}

/** Une carte du test : son état à droite (rien, bon, moyen ou mauvais, en cours). */
export function Card({ icon: Icon, title, state, hint, children }: { icon: LucideIcon; title: string; state: Check | 'busy' | null; hint?: string; children: ReactNode }) {
  return (
    <section className="g-card" data-state={state ?? 'todo'}>
      <header>
        <Icon />
        <b>{title}</b>
        <span className="g-sp" />
        {hint && <span className="g-hint">{hint}</span>}
        <span className={`g-st ${state ?? ''}`}>{state === 'ok' ? <Tick /> : state === 'warn' || state === 'fail' ? '!' : null}</span>
      </header>
      {children}
    </section>
  );
}

export function Pick({ label, value, list, onPick }: { label: string; value: string; list: { id: string; label: string }[]; onPick: (id: string) => void }) {
  if (!list.length) return null;
  return (
    <span className="g-sel">
      <select aria-label={label} value={list.some((d) => d.id === value) ? value : list[0].id} onChange={(e) => onPick(e.target.value)}>
        {list.map((d) => (
          <option key={d.id} value={d.id}>
            {d.label}
          </option>
        ))}
      </select>
      <ChevronDown />
    </span>
  );
}

export function Volume({ value, onChange }: { value: number; onChange: (v: number) => void }) {
  return (
    <input
      className="g-vol"
      type="range"
      min={0}
      max={100}
      aria-label="Volume"
      value={Math.round(value * 100)}
      style={{ '--v': `${value * 100}%` } as React.CSSProperties}
      onChange={(e) => onChange(Number(e.target.value) / 100)}
    />
  );
}

/** La crête du moment, en dBFS. */
export function peakDb(an: AnalyserNode, buf: Float32Array<ArrayBuffer>): number {
  an.getFloatTimeDomainData(buf);
  let p = 0;
  for (const x of buf) p = Math.max(p, Math.abs(x));
  return 20 * Math.log10(p + 1e-6);
}

/** Le vumètre : 60 dB, retombée douce, crête tenue une seconde. Il se dessine sans repasser par React. */
export function Vu({ an, gain = 1 }: { an: AnalyserNode | null; gain?: number }) {
  const mask = useRef<HTMLElement>(null);
  const top = useRef<HTMLElement>(null);
  const g = useRef(gain);
  useEffect(() => {
    g.current = gain;
  }, [gain]);
  useEffect(() => {
    let raf = 0;
    let at = 0;
    let level = 0;
    let peak = 0;
    let held = 0;
    const buf = an ? new Float32Array(an.fftSize) : null;
    const draw = (now: number) => {
      const dt = at ? Math.min(0.1, (now - at) / 1000) : 0;
      at = now;
      const db = an && buf ? peakDb(an, buf) + 20 * Math.log10(g.current + 1e-6) : -120;
      const v = Math.max(0, Math.min(1, (db + 60) / 60));
      level = Math.max(v, level - dt * 0.6);
      if (level >= peak) {
        peak = level;
        held = now;
      } else if (now - held > 1000) peak = Math.max(level, peak - dt * 0.6);
      if (mask.current) mask.current.style.left = `${level * 100}%`;
      if (top.current) {
        top.current.style.left = `calc(${peak * 100}% - 2px)`;
        top.current.style.opacity = peak > 0.01 ? '1' : '0';
      }
      raf = requestAnimationFrame(draw);
    };
    raf = requestAnimationFrame(draw);
    return () => cancelAnimationFrame(raf);
  }, [an]);
  return (
    <div className="g-vu">
      <b ref={mask} />
      <u ref={top} />
    </div>
  );
}

/** La musique du test du son : quelques accords doux, en boucle. */
export function music(ctx: AudioContext, to: AudioNode): () => void {
  const out = ctx.createGain();
  out.gain.value = 0.3;
  out.connect(to);
  const chords = [
    [261.6, 329.6, 392.0],
    [220.0, 261.6, 329.6],
    [174.6, 220.0, 261.6],
    [196.0, 246.9, 293.7],
  ];
  let i = 0;
  let stop = false;
  const play = () => {
    if (stop) return;
    const t = ctx.currentTime;
    chords[i % chords.length].forEach((f, k) => {
      const o = ctx.createOscillator();
      const g = ctx.createGain();
      o.type = k === 0 ? 'triangle' : 'sine';
      o.frequency.value = f;
      g.gain.setValueAtTime(0, t + k * 0.12);
      g.gain.linearRampToValueAtTime(0.5, t + k * 0.12 + 0.05);
      g.gain.exponentialRampToValueAtTime(0.001, t + 1.1);
      o.connect(g).connect(out);
      o.start(t + k * 0.12);
      o.stop(t + 1.2);
    });
    i++;
  };
  play();
  const timer = setInterval(play, 1000);
  return () => {
    stop = true;
    clearInterval(timer);
    out.disconnect();
  };
}

/** Le navigateur laisse-t-il la page régler le volume ? (Pas sur iPhone : ce sont ses boutons.) */
export const canVolume = (() => {
  const a = document.createElement('audio');
  a.volume = 0.5;
  return a.volume === 0.5;
})();

/** Le débit et le trajet, comme on les lit. */
export function rate(kbps: number, rtt: number): string {
  const r = kbps >= 1000 ? `${(kbps / 1000).toLocaleString('fr-FR', { maximumFractionDigits: 1 })} Mb/s` : `${Math.round(kbps)} kb/s`;
  return `${r} · ${Math.round(rtt)} ms`;
}
