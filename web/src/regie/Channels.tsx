// La page Canaux : les invités en attente à gauche, les quatre canaux à droite. On glisse un invité
// vers un canal (échange si occupé), d'un canal à l'autre, ou on le remet en attente. Les flux
// (retour, son du retour, matrice, sorties) se relient dans le Routage du Core, les réglages sont
// dans Réglages › Call : ici, seulement les gestes.
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { Ellipsis, Headphones, Mic, MicOff, PhoneOff, Plus, SlidersHorizontal, Video, VideoOff, Volume2, Wifi } from 'lucide-react';
import { confirmDialog, toast } from '@strata/ui';
import { api } from './api';
import { Equipment } from './Equipment';
import { send, useLive } from './live';
import { listen as openSound, talk as openMic } from './intercom';
import type { Channel, Check, Fmt, Guest, Me, State } from './types';

type Tab = 'all' | 'pgm' | 'wait' | 'test';

/** Une image rafraîchie sans clignoter : la suivante est chargée avant d'être montrée. */
export function LiveImg({ src, every, className }: { src: string; every: number; className?: string }) {
  const [shown, setShown] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    let k = 0;
    const load = () => {
      const url = `${src}${src.includes('?') ? '&' : '?'}k=${Date.now()}-${k++}`;
      const im = new Image();
      im.onload = () => alive && setShown(url);
      im.onerror = () => alive && setShown(null);
      im.src = url;
    };
    load();
    const t = setInterval(load, every);
    return () => {
      alive = false;
      clearInterval(t);
    };
  }, [src, every]);
  return shown ? <img className={className} src={shown} alt="" draggable={false} /> : null;
}

const dot = (c: Check) => (c === 'ok' ? 'ok' : c === 'warn' ? 'warn' : c === 'fail' ? 'bad' : '');

export function Checks({ g, device = true }: { g: Guest; device?: boolean }) {
  const cls = (c: Check) => (c === 'ok' ? 'ok' : c === 'warn' ? 'wn' : c === 'fail' ? 'bad' : '');
  return (
    <div className="cl-chk">
      <span className={g.cam ? cls(g.tests.cam) : ''} title="Caméra">
        {g.cam ? <Video /> : <VideoOff />}
      </span>
      <span className={g.mic ? cls(g.tests.mic) : ''} title="Micro">
        {g.mic ? <Mic /> : <MicOff />}
      </span>
      <span className={cls(g.tests.spk)} title="Son">
        <Volume2 />
      </span>
      <span className={cls(g.tests.net)} title="Réseau">
        <Wifi />
      </span>
      {device && (
        <>
          <span className="cl-sp" />
          <span>{g.device}</span>
        </>
      )}
    </div>
  );
}

/** La définition reçue : « 1080p », que l'image soit couchée ou debout. */
export function res(g: Guest): string {
  const { w, h } = g.stats;
  const p = w && h ? Math.min(w, h) : h;
  return p ? `${p}p` : '—';
}

export function netLine(g: Guest): string {
  const st = g.stats;
  const parts: string[] = [];
  if (st.kbps) parts.push(`${(st.kbps / 1000).toFixed(1)} Mb/s`);
  if (st.rtt) parts.push(`${Math.round(st.rtt)} ms`);
  if (st.loss >= 0.5) parts.push(`${st.loss.toFixed(1)} %`);
  return parts.join(' · ');
}

/** Ce que la sortie du canal a manqué (rien si tout est passé). */
export function fluidLine(f?: Channel['fluidity']): string {
  if (!f) return '';
  const parts: string[] = [];
  const holes = f.holes + f.audioHoles;
  const late = f.late + f.audioLate;
  if (holes) parts.push(`${holes} trous`);
  if (late) parts.push(`${late} retards`);
  if (f.underruns) parts.push(`${f.underruns} son`);
  return parts.join(' · ');
}

function Tally({ t }: { t: Channel['tally'] }) {
  if (t === 'pgm') return <span className="cl-tl pgm">ANTENNE</span>;
  if (t === 'pvw') return <span className="cl-tl pvw">PRÉVISU</span>;
  return null;
}

function Seg<T extends string>({ value, options, onChange, disabled }: { value: T; options: T[]; onChange: (v: T) => void; disabled?: boolean }) {
  return (
    <div className="cl-seg">
      {options.map((o) => (
        <button key={o} type="button" className={o === value ? 'on' : ''} disabled={disabled} onClick={() => o !== value && onChange(o)}>
          {o}
        </button>
      ))}
    </div>
  );
}
export { Seg };

function place(guest: string, ch: number) {
  api('POST', '/api/place', { guest, ch }).catch((e: Error) => toast(e.message, 'error'));
}

function useDrop(dest: number, can: boolean) {
  const [over, setOver] = useState(false);
  const props = can
    ? {
        onDragOver: (e: React.DragEvent) => {
          if (!e.dataTransfer.types.includes('text/x-call-guest')) return;
          e.preventDefault();
          setOver(true);
        },
        onDragLeave: (e: React.DragEvent) => {
          if (!(e.currentTarget as HTMLElement).contains(e.relatedTarget as Node)) setOver(false);
        },
        onDrop: (e: React.DragEvent) => {
          e.preventDefault();
          setOver(false);
          const id = e.dataTransfer.getData('text/x-call-guest');
          if (id) place(id, dest);
        },
      }
    : {};
  return [over, props] as const;
}

function drag(id: string, can: boolean) {
  if (!can) return {};
  return {
    draggable: true,
    onDragStart: (e: React.DragEvent) => {
      e.dataTransfer.setData('text/x-call-guest', id);
      e.dataTransfer.effectAllowed = 'move';
      (e.currentTarget as HTMLElement).classList.add('cl-dragging');
    },
    onDragEnd: (e: React.DragEvent) => (e.currentTarget as HTMLElement).classList.remove('cl-dragging'),
  };
}

export function Channels({ s, me, onInvite }: { s: State; me: Me; onInvite: () => void }) {
  const [tab, setTab] = useState<Tab>('all');
  const [eq, setEq] = useState<string | null>(null);
  const [talk, setTalk] = useState<Set<number>>(new Set());
  const [ear, setEar] = useState<Set<number>>(new Set());
  const builtin = s.mode === 'builtin';
  const canMove = me.rights.channels;

  // L'intercom intégré : ce que la régie dit et écoute part au serveur à chaque changement.
  useEffect(() => {
    if (!builtin) return;
    send({ t: 'intercom', talk: [...talk], listen: [...ear] });
    if (talk.size) void openMic(true).catch(() => toast('Micro refusé', 'error'));
    else void openMic(false);
  }, [talk, ear, builtin]);

  const testing = s.waiting.filter((g) => !g.ready);
  const ready = s.waiting.filter((g) => g.ready);
  const onAir = s.channels.filter((c) => c.tally === 'pgm' && c.guest);
  const shownCh = tab === 'pgm' ? onAir : s.channels;
  const shownWait = tab === 'wait' ? ready : tab === 'test' ? testing : s.waiting;
  const [overQ, dropQ] = useDrop(0, canMove);
  const talkAll = builtin && me.rights.talk;
  const eqGuest = eq ? [...s.channels.map((c) => c.guest), ...s.waiting].find((g) => g?.id === eq) ?? null : null;

  return (
    <div className="cl-page">
      <div className="cl-bar">
        {talkAll && (
          <HoldButton
            className="cl-act row"
            onChange={(on) => setTalk(on ? new Set(s.channels.filter((c) => c.guest).map((c) => c.n)) : new Set())}
          >
            <Headphones size={17} />
            Parler à tous
          </HoldButton>
        )}
        <span className="cl-sp" />
        <AccessWarning s={s} />
        {me.rights.invite && (
          <button type="button" className="st-btn primary" onClick={onInvite}>
            <Plus size={15} />
            Invitation
          </button>
        )}
      </div>
      <div className="cl-split">
        <aside className={`cl-lp ${overQ ? 'over' : ''}`} {...dropQ}>
          <div className="cl-qh">
            En attente <span className="cl-tag">{s.waiting.length}</span>
          </div>
          <div className="cl-wl">
            {shownWait.map((g) => (
              <div key={g.id} className={`cl-wc ${g.ready ? '' : 'wait'}`} {...drag(g.id, canMove && g.ready)}>
                <div className="cl-th">{g.snap && g.cam ? <LiveImg src={`/api/guests/${g.id}/snap`} every={3000} /> : <div className="cl-camoff"><VideoOff /></div>}</div>
                <div className="cl-min">
                  <b className="cl-ell">{g.name}</b>
                  <div className="cl-muted cl-small cl-ell">{[g.show, g.device].filter(Boolean).join(' · ')}</div>
                  <div className="cl-wrow">
                    {g.away ? (
                      <>
                        <span className="cl-dot warn" />
                        <span className="cl-t2 cl-small">Reconnexion…</span>
                      </>
                    ) : g.ready ? (
                      <Checks g={g} device={false} />
                    ) : (
                      <>
                        <span className="cl-dot warn" />
                        <span className="cl-t2 cl-small">En test</span>
                      </>
                    )}
                    <span className="cl-sp" />
                    {g.auto ? <span className="cl-tag">Auto → {g.auto}</span> : null}
                    {g.away && canMove && (
                      <button type="button" className="cl-ib" title="Raccrocher" onClick={() => void api('POST', `/api/guests/${g.id}/hang`).catch((e: Error) => toast(e.message, 'error'))}>
                        <PhoneOff />
                      </button>
                    )}
                  </div>
                </div>
              </div>
            ))}
          </div>
        </aside>
        <div className="cl-scroll">
          <div className="cl-chs">
            {shownCh.map((c) => (
              <ChannelCard
                key={c.n}
                c={c}
                me={me}
                builtin={builtin}
                talking={talk.has(c.n)}
                listening={ear.has(c.n)}
                onTalk={(on) =>
                  setTalk((t) => {
                    const n = new Set(t);
                    if (on) n.add(c.n);
                    else n.delete(c.n);
                    return n;
                  })
                }
                onListen={() => {
                  void openSound();
                  setEar((t) => {
                    const n = new Set(t);
                    if (n.has(c.n)) n.delete(c.n);
                    else n.add(c.n);
                    return n;
                  });
                }}
                onEquipment={() => c.guest && setEq(c.guest.id)}
              />
            ))}
          </div>
        </div>
      </div>
      <div className="cl-tabs">
        <button type="button" className={tab === 'all' ? 'on' : ''} onClick={() => setTab('all')}>
          Canaux <small>{s.channels.filter((c) => c.guest).length}/4</small>
        </button>
        <button type="button" className={tab === 'pgm' ? 'on' : ''} onClick={() => setTab('pgm')}>
          À l'antenne <small>{onAir.length}</small>
        </button>
        <button type="button" className={tab === 'wait' ? 'on' : ''} onClick={() => setTab('wait')}>
          En attente <small>{ready.length}</small>
        </button>
        <button type="button" className={tab === 'test' ? 'on' : ''} onClick={() => setTab('test')}>
          En test <small>{testing.length}</small>
        </button>
      </div>
      {eqGuest && <Equipment g={eqGuest} me={me} onClose={() => setEq(null)} />}
    </div>
  );
}

/** Parler : maintenu, ou verrouillé d'un double-clic. */
function HoldButton({ className, active, onChange, children }: { className: string; active?: boolean; onChange: (on: boolean) => void; children: ReactNode }) {
  const [held, setHeld] = useState(false);
  const [locked, setLocked] = useState(false);
  const on = held || locked || !!active;
  const prev = useRef(on);
  useEffect(() => {
    if (prev.current !== (held || locked)) onChange(held || locked);
    prev.current = held || locked;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [held, locked]);
  return (
    <button
      type="button"
      className={`${className} ${on ? 'on' : ''} ${locked ? 'locked' : ''}`}
      title="Maintenir · double-clic : verrouiller"
      onPointerDown={(e) => {
        (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
        setHeld(true);
      }}
      onPointerUp={() => setHeld(false)}
      onPointerCancel={() => setHeld(false)}
      onDoubleClick={() => setLocked((l) => !l)}
    >
      {children}
    </button>
  );
}

function Meter({ n, mute }: { n: number; mute: boolean }) {
  const db = useLive((l) => l.levels[n - 1] ?? -90);
  const w = mute ? 0 : Math.max(0, Math.min(1, (db + 60) / 60)) * 100;
  return (
    <div className="cl-meter" title={mute ? 'Coupé' : `${Math.round(db)} dBFS`}>
      <i style={{ width: `${w}%` }} />
    </div>
  );
}

function ChannelCard({
  c,
  me,
  builtin,
  talking,
  listening,
  onTalk,
  onListen,
  onEquipment,
}: {
  c: Channel;
  me: Me;
  builtin: boolean;
  talking: boolean;
  listening: boolean;
  onTalk: (on: boolean) => void;
  onListen: () => void;
  onEquipment: () => void;
}) {
  const [ret, setRet] = useState(false);
  const [gain, setGain] = useState(c.gain);
  const editing = useRef(false);
  useEffect(() => {
    if (!editing.current) setGain(c.gain);
  }, [c.gain]);
  const [over, dropProps] = useDrop(c.n, me.rights.channels);
  const g = c.guest;
  const can = me.rights.channels;
  const patch = (b: Record<string, unknown>) => api('POST', `/api/channels/${c.n}`, b).catch((e: Error) => toast(e.message, 'error'));
  const fmt = (
    <Seg<Fmt> value={c.fmt} options={['16:9', '9:16']} disabled={!can} onChange={(f) => void patch({ fmt: f })} />
  );
  const retLabel = [c.ret, c.retAudio].filter(Boolean).join(' · ');
  if (!g) {
    return (
      <div className={`cl-ch ${over ? 'over' : ''}`} {...dropProps}>
        <div className="cl-hd">
          <span className="cl-num">{c.n}</span>
          <b className="cl-muted cl-normal">Libre</b>
        </div>
        <div className="cl-vid empty">
          <span>{c.awaited ? `Auto · ${c.awaited}` : 'Libre'}</span>
        </div>
        <div className="cl-bd">
          <dl className="cl-kv">
            <dt>Format</dt>
            <dd>{fmt}</dd>
            <Returns c={c} me={me} />
          </dl>
        </div>
        <div className="cl-ft">
          <span className="cl-tag">{c.output}</span>
        </div>
      </div>
    );
  }
  const net = netLine(g);
  const fluid = fluidLine(c.fluidity);
  return (
    <div className={`cl-ch ${over ? 'over' : ''}`} {...dropProps}>
      <div className="cl-hd">
        <span className="cl-num">{c.n}</span>
        <b className="cl-ell">{g.name}</b>
        <span className="cl-sp" />
        <Tally t={c.tally} />
      </div>
      <div className={`cl-vid ${c.fmt === '9:16' ? 'tall' : ''}`} {...drag(g.id, can)}>
        {ret ? (
          <>
            {c.retLive ? <LiveImg src={`/api/channels/${c.n}/return`} every={1000} /> : <div className="cl-camoff" />}
            {retLabel && (
              <div className="cl-fmt">
                <span className="cl-tl off">{retLabel}</span>
              </div>
            )}
          </>
        ) : (
          <>
            {g.cam && c.live ? <LiveImg src={`/api/channels/${c.n}/preview`} every={1000} /> : <div className="cl-camoff">{g.cam ? null : <VideoOff />}</div>}
            {wrongWay(g, c.fmt) && (
              <div className="cl-fmt">
                <span className="cl-tl warn">{c.fmt === '16:9' ? 'Vertical' : 'Horizontal'}</span>
              </div>
            )}
            <div className="cl-q">
              <span className={`cl-dot ${dot(g.net)}`} />
              {res(g)}
            </div>
          </>
        )}
        <button type="button" className={`cl-vt ${ret ? 'on' : ''}`} onClick={() => setRet((r) => !r)}>
          Retour
        </button>
      </div>
      <div className="cl-bd">
        {!!c.issues?.length && (
          <div className="cl-issues">
            {c.issues.map((x) => (
              <div key={x}>
                <span className="cl-dot warn" />
                {x}
              </div>
            ))}
          </div>
        )}
        <Checks g={g} />
        <Meter n={c.n} mute={c.mute} />
        <div className="cl-gain">
          <input
            className="cl-fader"
            type="range"
            min={-40}
            max={12}
            step={0.5}
            value={gain}
            disabled={!can}
            title="Gain"
            onPointerDown={() => (editing.current = true)}
            onPointerUp={() => (editing.current = false)}
            onChange={(e) => {
              const v = Number(e.target.value);
              setGain(v);
              void patch({ gain: v });
            }}
            onDoubleClick={() => {
              setGain(0);
              void patch({ gain: 0 });
            }}
          />
          <span className="cl-mono cl-t2">{gain > 0 ? '+' : ''}{gain.toFixed(1)} dB</span>
        </div>
        {builtin && (
          <div className="cl-acts">
            {me.rights.talk ? (
              <HoldButton className="cl-act" active={talking} onChange={onTalk}>
                <Headphones />
                Parler
              </HoldButton>
            ) : (
              <span />
            )}
            <button type="button" className={`cl-act ${listening ? 'on' : ''}`} onClick={onListen}>
              <Volume2 />
              Écouter
            </button>
            <button type="button" className={`cl-act ${c.mute ? 'mut' : ''}`} disabled={!can} onClick={() => void patch({ mute: !c.mute })}>
              <MicOff />
              Couper
            </button>
          </div>
        )}
        <dl className="cl-kv">
          <dt>Format</dt>
          <dd>{fmt}</dd>
          {net && (
            <>
              <dt>Réseau</dt>
              <dd className="cl-mono cl-t2 cl-small">{net}</dd>
            </>
          )}
          {fluid && (
            <>
              <dt>Sortie</dt>
              <dd className="cl-mono cl-t2 cl-small">{fluid}</dd>
            </>
          )}
          <Returns c={c} me={me} />
        </dl>
      </div>
      <div className="cl-ft">
        <span className="cl-tag">{c.output}</span>
        <span className="cl-sp" />
        {can && (
          <>
            <button type="button" className="cl-ib" title="Équipement" onClick={onEquipment}>
              <SlidersHorizontal />
            </button>
            <button
              type="button"
              className="cl-ib"
              title="Raccrocher"
              onClick={async () => {
                if (c.tally === 'pgm' && !(await confirmDialog({ title: `Raccrocher ${g.name} ?`, message: 'Canal à l\'antenne', confirm: 'Raccrocher', danger: true }))) return;
                api('POST', `/api/channels/${c.n}/hang`).catch((e: Error) => toast(e.message, 'error'));
              }}
            >
              <PhoneOff />
            </button>
          </>
        )}
      </div>
    </div>
  );
}

/** Le port d'une entrée de Call dans le Routage du Core, où se relie sa source. */
function flowUrl(cockpit: string | null, input: string): string {
  const path = `reglages/flux/routage#${encodeURIComponent(`i:call/${input}`)}`;
  try {
    return new URL(path, new URL(cockpit || '/', location.href)).toString();
  } catch {
    return `/${path}`;
  }
}

/** Ce que l'invité reçoit (image, son, matrice), relié dans le Routage du Core : lu ici, un lien
 * vers son port. */
function Returns({ c, me }: { c: Channel; me: Me }) {
  const row = (label: string, value: string | null, input: string) => (
    <>
      <dt>{label}</dt>
      <dd className="cl-flow">
        <span className="cl-ell">{value || '—'}</span>
        {me.user.admin && (
          <a className="cl-flow-a" href={flowUrl(me.cockpit, input)} target="_top" title="Routage">
            <Ellipsis />
          </a>
        )}
      </dd>
    </>
  );
  return (
    <>
      {row('Retour', c.ret, String(c.n))}
      {row('Son', c.retAudio, `a${c.n}`)}
      {c.mx !== null && row('Matrice', c.mx, 'mx')}
    </>
  );
}

/** Le téléphone n'est pas tenu dans le sens du format du canal. */
function wrongWay(g: Guest, fmt: Fmt): boolean {
  return g.phone && (fmt === '16:9' ? g.portrait : !g.portrait);
}

/** L'accès des invités : un avertissement s'il y a un vrai problème, sinon une info discrète. */
export function AccessWarning({ s }: { s: State }) {
  const w = s.access?.warning;
  const i = s.access?.info;
  if (!w && !i) return null;
  return (
    <span className="cl-access" title={s.access.base}>
      {w && <span className="cl-dot warn" />}
      {w ?? i}
    </span>
  );
}
