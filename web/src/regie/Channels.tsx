// La page Canaux : les invités en attente à gauche, les quatre canaux à droite. On glisse un invité
// vers un canal (échange si occupé), d'un canal à l'autre, ou on le remet en attente. Les flux
// se relient dans le Routage du Core ; la source d'un retour et de la matrice se choisit aussi ici,
// c'est le même lien. Les réglages sont dans Réglages › Call : ici, seulement les gestes.
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { Hand, Headphones, Mic, MicOff, PhoneOff, Plus, SlidersHorizontal, Video, VideoOff, Volume2, Wifi } from 'lucide-react';
import { confirmDialog, Dropdown, toast } from '@strata/ui';
import { api } from './api';
import { Equipment } from './Equipment';
import { send, useLive } from './live';
import { listen as openSound, talk as openMic } from './intercom';
import { LivePicture } from './pictures';
import { choices, link, useSources, type Sources } from './sources';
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

/** Une entrée donnée à ce poste (Core › Postes). */
const takes = (me: Me, input: string) => !me.inputs || me.inputs.includes(input);
/** Un canal dont ce poste a l'antenne. */
const drives = (me: Me, n: number) => !me.outputs || me.outputs.includes(String(n));
/** Un canal montré à ce poste : il en a l'antenne, ou le prépare. */
const sees = (me: Me, n: number) => drives(me, n) || !me.prep || me.prep.includes(String(n));
/** La main est à un autre poste. */
const held = (me: Me, c: Channel) => !!c.hand && c.hand.id !== me.hand;
/** Commander l'antenne d'un canal : son poste le peut ; chaque geste a encore son droit. */
const commands = (me: Me, c: Channel) => drives(me, c.n) && !held(me, c);

export function Channels({ s, me, onInvite }: { s: State; me: Me; onInvite: () => void }) {
  const [tab, setTab] = useState<Tab>('all');
  const [eq, setEq] = useState<string | null>(null);
  const [talk, setTalk] = useState<Set<number>>(new Set());
  const [ear, setEar] = useState<Set<number>>(new Set());
  const builtin = s.mode === 'builtin';
  const may = me.rights;
  const canMove = may.place;
  const sources = useSources(may.return);
  const mx = s.channels[0];

  // L'intercom intégré : ce que la régie dit et écoute part au serveur à chaque changement.
  useEffect(() => {
    if (!builtin) return;
    send({ t: 'intercom', talk: [...talk], listen: [...ear] });
    if (talk.size) void openMic(true).catch(() => toast('Micro refusé', 'error'));
    else void openMic(false);
  }, [talk, ear, builtin]);

  const testing = s.waiting.filter((g) => !g.ready);
  const ready = s.waiting.filter((g) => g.ready);
  // Les canaux de ce poste.
  const mine = s.channels.filter((c) => sees(me, c.n));
  const onAir = mine.filter((c) => c.tally === 'pgm' && c.guest);
  const shownCh = tab === 'pgm' ? onAir : mine;
  const shownWait = tab === 'wait' ? ready : tab === 'test' ? testing : s.waiting;
  const [overQ, dropQ] = useDrop(0, canMove);
  const talks = mine.filter((c) => drives(me, c.n));
  const talkAll = builtin && me.rights.talk && talks.length > 0;
  const eqGuest = eq ? [...s.channels.map((c) => c.guest), ...s.waiting].find((g) => g?.id === eq) ?? null : null;

  return (
    <div className="cl-page">
      <div className="cl-bar">
        {talkAll && (
          <HoldButton
            className="cl-act row"
            onChange={(on) => setTalk(on ? new Set(talks.filter((c) => c.guest).map((c) => c.n)) : new Set())}
          >
            <Headphones size={17} />
            Parler à tous
          </HoldButton>
        )}
        {!builtin && mx && (
          <div className="cl-mx">
            <span className="cl-l">Matrice</span>
            <Dropdown className="cl-drop" title="Matrice" value={mx.mxKey} options={choices(sources.sound, 'Aucune', mx.mxKey, mx.mx)} disabled={!may.return || !takes(me, 'mx')} onChange={(v) => link('mx', v)} />
          </div>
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
                    {g.away && may.hang && (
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
                sources={sources}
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
          Canaux <small>{mine.filter((c) => c.guest).length}/{mine.length}</small>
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

/** L'image en direct d'un canal ou de son retour ; `poll`, une image par seconde, tant que le direct
 * n'est pas là. */
function Picture({ slot, poll }: { slot: number; poll?: string }) {
  const [live, setLive] = useState(false);
  return (
    <>
      {!live && poll && <LiveImg src={poll} every={1000} />}
      <LivePicture slot={slot} onLive={setLive} />
    </>
  );
}

/** Couper la caméra ou le micro de l'invité ; les rallumer lui demande son accord. */
function DeviceButton({ g, k, can }: { g: Guest; k: 'cam' | 'mic'; can: boolean }) {
  const on = k === 'cam' ? g.cam : g.mic;
  const ask = g.asking.includes(k);
  const name = k === 'cam' ? 'la caméra' : 'le micro';
  const [On, Off] = k === 'cam' ? [Video, VideoOff] : [Mic, MicOff];
  return (
    <button
      type="button"
      className={`cl-dv ${ask ? 'ask' : on ? '' : 'off'}`}
      title={ask ? 'Demande envoyée' : on ? `Couper ${name}` : `Demander ${name}`}
      disabled={!can || ask}
      onClick={() => void api('POST', `/api/guests/${g.id}/device`, { k, on: !on }).catch((e: Error) => toast(e.message, 'error'))}
    >
      {on ? <On /> : <Off />}
    </button>
  );
}

function DeviceSelect({ g, k, can }: { g: Guest; k: 'cam' | 'mic'; can: boolean }) {
  const list = k === 'cam' ? g.caps.cams : g.caps.mics;
  const id = k === 'cam' ? g.eq.camId : g.eq.micId;
  return (
    <Dropdown
      className="cl-drop"
      title={k === 'cam' ? 'Caméra' : 'Micro'}
      value={id || list[0]?.id || ''}
      options={list.map((d) => ({ value: d.id, label: d.label }))}
      placeholder="—"
      disabled={!can || !list.length}
      onChange={(v) => void api('POST', `/api/guests/${g.id}/eq`, k === 'cam' ? { camId: v } : { micId: v }).catch((e: Error) => toast(e.message, 'error'))}
    />
  );
}

function Gain({ c, can, patch }: { c: Channel; can: boolean; patch: (b: Record<string, unknown>) => void }) {
  const [gain, setGain] = useState(c.gain);
  const editing = useRef(false);
  useEffect(() => {
    if (!editing.current) setGain(c.gain);
  }, [c.gain]);
  return (
    <div className="cl-lvl">
      <Meter n={c.n} mute={c.mute} />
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
          patch({ gain: v });
        }}
        onDoubleClick={() => {
          setGain(0);
          patch({ gain: 0 });
        }}
      />
      <span className="cl-mono cl-t2">
        {gain > 0 ? '+' : ''}
        {gain.toFixed(1).replace('.', ',')} dB
      </span>
    </div>
  );
}

function ChannelCard({
  c,
  me,
  sources,
  builtin,
  talking,
  listening,
  onTalk,
  onListen,
  onEquipment,
}: {
  c: Channel;
  me: Me;
  sources: Sources;
  builtin: boolean;
  talking: boolean;
  listening: boolean;
  onTalk: (on: boolean) => void;
  onListen: () => void;
  onEquipment: () => void;
}) {
  const g = c.guest;
  // L'antenne du canal ; ses réglages, tant qu'il est libre, se préparent aussi.
  const can = commands(me, c);
  const may = me.rights;
  const [over, dropProps] = useDrop(c.n, can && may.place);
  const set = !g || can;
  const patch = (b: Record<string, unknown>) => void api('POST', `/api/channels/${c.n}`, b).catch((e: Error) => toast(e.message, 'error'));
  const fluid = g ? fluidLine(c.fluidity) : '';
  return (
    <div className={`cl-ch ${over ? 'over' : ''}`} {...dropProps}>
      <div className="cl-hd">
        <span className="cl-num" title={c.output}>
          {c.n}
        </span>
        <b className={`cl-ell ${g ? '' : 'cl-muted cl-normal'}`}>{g ? g.name : 'Libre'}</b>
        {g && <span className="cl-muted cl-small cl-ell">{g.device}</span>}
        <Tally t={c.tally} />
        <span className="cl-sp" />
        {!drives(me, c.n) && <span className="cl-tag cl-hand">Préparation</span>}
        {c.hand && (
          <span className="cl-tag cl-hand" title="Main">
            <Hand />
            {c.hand.name}
          </span>
        )}
        {held(me, c) && drives(me, c.n) && (may.place || may.hang || may.device || may.equipment || may.return) && (
          <button type="button" className="st-btn cl-take" onClick={() => void api('POST', `/api/channels/${c.n}/hand`).catch((e: Error) => toast(e.message, 'error'))}>
            Prendre la main
          </button>
        )}
        <Seg<Fmt> value={c.fmt} options={['16:9', '9:16']} disabled={!set || !may.equipment} onChange={(f) => patch({ fmt: f })} />
        {g && can && (
          <>
            {(may.equipment || may.device) && (
              <button type="button" className="cl-ib" title="Équipement" onClick={onEquipment}>
                <SlidersHorizontal />
              </button>
            )}
            {may.hang && (
              <button
                type="button"
                className="cl-ib"
                title="Raccrocher"
                onClick={async () => {
                  if (c.tally === 'pgm' && !(await confirmDialog({ title: `Raccrocher ${g.name} ?`, message: "Canal à l'antenne", confirm: 'Raccrocher', danger: true }))) return;
                  api('POST', `/api/channels/${c.n}/hang`).catch((e: Error) => toast(e.message, 'error'));
                }}
              >
                <PhoneOff />
              </button>
            )}
          </>
        )}
      </div>
      <div className="cl-two">
        <div className="cl-col">
          {g ? (
            <>
              <div className="cl-vid" {...drag(g.id, can && may.place)}>
                {g.cam && c.live ? (
                  <Picture key={g.id} slot={c.n - 1} poll={`/api/channels/${c.n}/preview`} />
                ) : (
                  <div className="cl-camoff">{g.cam ? null : g.asking.includes('cam') ? <span className="cl-asked">Demande envoyée</span> : <VideoOff />}</div>
                )}
                {wrongWay(g, c.fmt) && (
                  <div className="cl-fmt">
                    <span className="cl-tl warn">{c.fmt === '16:9' ? 'Vertical' : 'Horizontal'}</span>
                  </div>
                )}
                <div className="cl-q">
                  <span className={`cl-dot ${dot(g.net)}`} />
                  {[res(g), netLine(g).replace(/(\d)\.(\d)/g, '$1,$2')].filter(Boolean).join(' · ')}
                </div>
              </div>
              <div className="cl-line">
                <DeviceButton g={g} k="cam" can={can && may.device} />
                <DeviceSelect g={g} k="cam" can={can && may.equipment} />
              </div>
              <div className="cl-line">
                <DeviceButton g={g} k="mic" can={can && may.device} />
                <DeviceSelect g={g} k="mic" can={can && may.equipment} />
              </div>
              <Gain c={c} can={can && may.equipment} patch={patch} />
            </>
          ) : (
            <div className="cl-vid empty">
              <span>{c.awaited ? `Auto · ${c.awaited}` : 'Libre'}</span>
            </div>
          )}
        </div>
        <div className="cl-col">
          <div className="cl-vid">
            {c.retLive && <Picture key={c.retKey} slot={c.n + 3} poll={g || me.demo ? `/api/channels/${c.n}/return` : undefined} />}
            <div className="cl-fmt">
              <span className="cl-tl off">Retour</span>
            </div>
          </div>
          <div className="cl-line">
            <span className="cl-l">Image</span>
            <Dropdown className="cl-drop" title="Image du retour" value={c.retKey} options={choices(sources.picture, 'Aucun', c.retKey, c.ret)} disabled={!set || !may.return || !takes(me, String(c.n))} onChange={(v) => link(String(c.n), v)} />
          </div>
          <div className="cl-line">
            <span className="cl-l">Son</span>
            <Dropdown className="cl-drop" title="Son du retour" value={c.soundKey} options={choices(sources.sound, 'Intégré', c.soundKey, c.retAudio)} disabled={!set || !may.return || !takes(me, `a${c.n}`)} onChange={(v) => link(`a${c.n}`, v)} />
          </div>
          {builtin && g && (
            <div className="cl-acts">
              {me.rights.talk && drives(me, c.n) ? (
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
              <button type="button" className={`cl-act ${c.mute ? 'mut' : ''}`} disabled={!can || !may.device} onClick={() => patch({ mute: !c.mute })}>
                <MicOff />
                Couper
              </button>
            </div>
          )}
        </div>
      </div>
      {g && (!!c.issues?.length || fluid) && (
        <div className="cl-issues">
          {c.issues?.map((x) => (
            <div key={x}>
              <span className="cl-dot warn" />
              {x}
            </div>
          ))}
          {fluid && <div className="cl-mono">Sortie {fluid}</div>}
        </div>
      )}
    </div>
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
