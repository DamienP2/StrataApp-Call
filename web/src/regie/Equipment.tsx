// L'équipement de l'invité, piloté par la régie. Allumer sa caméra ou son micro lui demande son
// accord ; couper ne demande rien.
import { useEffect, useRef, useState } from 'react';
import { Modal, Switch, toast } from '@strata/ui';
import { api } from './api';
import { Seg } from './Channels';
import type { Equipment as Eq, Guest, Me } from './types';

export function Equipment({ g, me, onClose }: { g: Guest; me: Me; onClose: () => void }) {
  const [eq, setEq] = useState<Eq>(g.eq);
  const touched = useRef(0);
  // L'état venu du serveur, sauf pendant qu'on règle.
  useEffect(() => {
    if (Date.now() - touched.current > 1500) setEq(g.eq);
  }, [g.eq]);
  const can = me.rights.equipment;
  const put = (p: Partial<Eq>) => {
    touched.current = Date.now();
    setEq((e) => ({ ...e, ...p }));
    api('POST', `/api/guests/${g.id}/eq`, p).catch((e: Error) => toast(e.message, 'error'));
  };
  const device = (k: 'cam' | 'mic', on: boolean) => api('POST', `/api/guests/${g.id}/device`, { k, on }).catch((e: Error) => toast(e.message, 'error'));
  const asking = (k: string) => g.asking.includes(k);
  const sw = (k: 'cam' | 'mic') => (
    <span className={asking(k) ? 'cl-pend' : ''}>
      <Switch checked={k === 'cam' ? g.cam : g.mic} disabled={!me.rights.device || asking(k)} onChange={(v) => void device(k, v)} title={k === 'cam' ? 'Caméra' : 'Micro'} />
    </span>
  );
  const range = (r: [number, number, number] | null, v: number | null, on: (x: number) => void) =>
    r ? <input className="cl-fader" type="range" min={r[0]} max={r[1]} step={r[2]} value={v ?? (r[0] < 0 && r[1] > 0 ? 0 : r[0])} disabled={!can} onChange={(e) => on(Number(e.target.value))} /> : <span className="cl-muted">—</span>;
  return (
    <Modal
      title={g.name}
      onClose={onClose}
      footer={
        <button type="button" className="st-btn" onClick={onClose}>
          Fermer
        </button>
      }
    >
      <div className="cl-dev">
        <span className="cl-t2">Caméra</span>
        <select className="cl-sel" value={eq.camId} disabled={!can || !g.caps.cams.length} onChange={(e) => put({ camId: e.target.value })}>
          {!eq.camId && <option value="">{g.caps.cams[0]?.label ?? '—'}</option>}
          {g.caps.cams.map((d) => (
            <option key={d.id} value={d.id}>
              {d.label}
            </option>
          ))}
        </select>
        {sw('cam')}
        <span className="cl-t2">Micro</span>
        <select className="cl-sel" value={eq.micId} disabled={!can || !g.caps.mics.length} onChange={(e) => put({ micId: e.target.value })}>
          {!eq.micId && <option value="">{g.caps.mics[0]?.label ?? '—'}</option>}
          {g.caps.mics.map((d) => (
            <option key={d.id} value={d.id}>
              {d.label}
            </option>
          ))}
        </select>
        {sw('mic')}
        <span className="cl-t2">Qualité</span>
        <Seg<Eq['quality']> value={eq.quality} options={['720p', '1080p']} disabled={!can} onChange={(q) => put({ quality: q })} />
        <span />
        <span className="cl-t2">Zoom</span>
        {range(g.caps.zoom, eq.zoom, (x) => put({ zoom: x }))}
        <span />
        <span className="cl-t2">Exposition</span>
        {range(g.caps.exposure, eq.exposure, (x) => put({ exposure: x }))}
        <span />
        <span className="cl-t2">Gain micro</span>
        <input className="cl-fader" type="range" min={0} max={3} step={0.05} value={eq.gain} disabled={!can} onChange={(e) => put({ gain: Number(e.target.value) })} onDoubleClick={() => put({ gain: 1 })} />
        <span className="cl-mono cl-t2 cl-small">{Math.round(eq.gain * 100)} %</span>
        {g.caps.torch && (
          <>
            <span className="cl-t2">Lampe</span>
            <span />
            <Switch checked={eq.torch} disabled={!can} onChange={(v) => put({ torch: v })} />
          </>
        )}
        <span className="cl-t2">Anti-écho</span>
        <span />
        <Switch checked={eq.aec} disabled={!can} onChange={(v) => put({ aec: v })} />
        <span className="cl-t2">Anti-bruit</span>
        <span />
        <Switch checked={eq.ns} disabled={!can} onChange={(v) => put({ ns: v })} />
      </div>
      {g.asking.length > 0 && (
        <div className="cl-pendline">
          <span className="cl-dot warn" />
          En attente de l'invité
        </div>
      )}
    </Modal>
  );
}
