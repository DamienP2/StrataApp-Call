// Nouvelle invitation, ou ses heures à changer. Trois heures : l'envoi de l'e-mail, l'ouverture du
// lien, sa fermeture ; des préréglages depuis l'heure d'antenne, ou une heure libre.
import { useMemo, useState } from 'react';
import { Copy } from 'lucide-react';
import { Modal, toast } from '@strata/ui';
import { api, hm, when } from './api';
import { Seg } from './Channels';
import type { Fmt, Invite, Kind, Me, State } from './types';

type SendC = 'now' | 'at' | 'none';
type OpenC = 'now' | '60' | '30' | 'at';
type CloseC = '60' | '120' | '240' | 'eod' | 'at';

const MIN = 60_000;
const pad = (n: number) => String(n).padStart(2, '0');
const day = (ms: number) => {
  const d = new Date(ms);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
};
const time = (ms: number) => hm(ms);
const join = (d: string, t: string): number | null => {
  if (!d || !/^\d{1,2}:\d{2}$/.test(t)) return null;
  const v = new Date(`${d}T${t.padStart(5, '0')}`).getTime();
  return Number.isFinite(v) ? v : null;
};
const eod = (ms: number) => {
  const d = new Date(ms);
  d.setHours(23, 59, 0, 0);
  return d.getTime();
};

/** Copier dans le presse-papiers (avec un repli hors HTTPS). */
export async function copy(text: string) {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    const t = document.createElement('textarea');
    t.value = text;
    document.body.appendChild(t);
    t.select();
    document.execCommand('copy');
    t.remove();
  }
  toast('Lien copié');
}

/** Le lien et son QR code. */
export function LinkBox({ id, link }: { id: string; link: string }) {
  return (
    <div className="cl-linkbox">
      <img className="cl-qr" src={`/api/invites/${id}/qr.svg`} alt="" />
      <div className="cl-linkcol">
        <div className="cl-link">
          <span className="cl-mono cl-t2 cl-ell">{link}</span>
          <button type="button" className="st-btn small" onClick={() => void copy(link)}>
            <Copy size={14} />
            Copier
          </button>
        </div>
      </div>
    </div>
  );
}

export function InviteModal({ s, me, kind: k0, edit, onClose }: { s: State; me: Me; kind: Kind; edit?: Invite; onClose: () => void }) {
  const now = Date.now();
  const e = edit;
  const [name, setName] = useState(e?.name ?? '');
  const [role, setRole] = useState(e?.role ?? '');
  const [email, setEmail] = useState(e?.email ?? '');
  const [kind, setKind] = useState<Kind>(e?.kind ?? k0);
  const [show, setShow] = useState(e?.show ?? '');
  const [airDay, setAirDay] = useState(day(e?.air ?? now));
  const [airTime, setAirTime] = useState(e?.air ? time(e.air) : '');
  const [target, setTarget] = useState(e?.target ?? 0);
  const [fmt, setFmt] = useState<Fmt>(e?.fmt ?? '16:9');
  const [sendC, setSendC] = useState<SendC>(e ? (e.sendAt && !e.mailed ? 'at' : 'none') : 'now');
  const [sendT, setSendT] = useState(e?.sendAt ? time(e.sendAt) : '');
  const [openC, setOpenC] = useState<OpenC>(e ? 'at' : ((['now', '60', '30'].includes(s.openDefault) ? s.openDefault : '60') as OpenC));
  const [openD, setOpenD] = useState(day(e?.opens ?? now));
  const [openT, setOpenT] = useState(e ? time(e.opens) : '');
  const [closeC, setCloseC] = useState<CloseC>(e ? 'at' : ((['60', '120', '240', 'eod'].includes(s.closeDefault) ? s.closeDefault : '120') as CloseC));
  const [closeD, setCloseD] = useState(day(e?.closes ?? now));
  const [closeT, setCloseT] = useState(e ? time(e.closes) : '');
  const [busy, setBusy] = useState(false);
  const [made, setMade] = useState<Invite | null>(null);

  const shows = useMemo(() => [...new Set(s.invites.map((i) => i.show).filter(Boolean))], [s.invites]);
  const air = airTime ? join(airDay, airTime) : null;

  // Les heures qui en résultent, montrées à côté des choix.
  const opens = openC === 'now' ? now : openC === 'at' ? join(openD, openT) : air ? air - Number(openC) * MIN : now;
  const closes =
    closeC === 'at' ? join(closeD, closeT) : closeC === 'eod' ? eod(air ?? opens ?? now) : air ? air + Number(closeC) * MIN : (opens ?? now) + s.linkHours * 60 * MIN;
  const sendAt = sendC === 'now' ? now : sendC === 'at' ? join(airDay, sendT) : null;
  const wrong = !name.trim() || opens === null || closes === null || closes <= opens || (sendC === 'at' && sendAt === null);

  async function submit() {
    if (wrong || busy) return;
    setBusy(true);
    const body: Record<string, unknown> = {
      name,
      role,
      email,
      kind,
      show,
      air,
      target: kind === 'off' ? 0 : target,
      fmt,
      opens: openC === 'at' ? opens : openC,
      closes: closeC === 'at' ? closes : closeC,
    };
    if (!e?.mailed && me.rights.invite) body.send = sendC === 'at' ? sendAt : sendC === 'now' && email ? 'now' : 'none';
    try {
      const r = await api<Invite>(e ? 'PATCH' : 'POST', e ? `/api/invites/${e.id}` : '/api/invites', body);
      if (e) onClose();
      else setMade(r);
    } catch (x) {
      const m = (x as Error).message;
      toast(m === 'email' ? 'E-mail invalide' : m === 'closes' ? 'Heures incohérentes' : m, 'error');
    } finally {
      setBusy(false);
    }
  }

  if (made) {
    return (
      <Modal
        title={made.name}
        onClose={onClose}
        footer={
          <button type="button" className="st-btn primary" onClick={onClose}>
            Fermer
          </button>
        }
      >
        <div className="cl-form">
          {made.link && <LinkBox id={made.id} link={made.link} />}
          <div className="cl-muted">
            Ouvre {when(made.opens)} · Ferme {when(made.closes)}
            {made.sendAt ? ` · Mail ${when(made.sendAt)}` : ''}
          </div>
        </div>
      </Modal>
    );
  }

  const at = (d: string, setD: (v: string) => void, t: string, setT: (v: string) => void) => (
    <div className="cl-at">
      <input className="cl-inp" type="date" value={d} onChange={(x) => setD(x.target.value)} />
      <input className="cl-inp cl-mono" type="time" value={t} onChange={(x) => setT(x.target.value)} />
    </div>
  );
  const res = (v: number | null) => <span className="cl-mono cl-muted cl-res">{v ? when(v) : '—'}</span>;

  return (
    <Modal
      title={e ? e.name : 'Nouvelle invitation'}
      wide
      onClose={onClose}
      onSubmit={() => void submit()}
      footer={
        <>
          <button type="button" className="st-btn" onClick={onClose}>
            Annuler
          </button>
          <button type="button" className="st-btn primary" disabled={wrong || busy} onClick={() => void submit()}>
            {e ? 'Enregistrer' : sendC === 'now' && email ? 'Envoyer' : 'Créer'}
          </button>
        </>
      }
    >
      <div className="cl-form">
        <div className="cl-row3">
          <label className="cl-f">
            <span>Nom</span>
            <input className="cl-inp" value={name} autoFocus={!e} onChange={(x) => setName(x.target.value)} placeholder="Prénom Nom" />
          </label>
          <label className="cl-f">
            <span>Rôle</span>
            <input className="cl-inp" value={role} onChange={(x) => setRole(x.target.value)} />
          </label>
          <label className="cl-f">
            <span>E-mail</span>
            <input className="cl-inp" type="email" value={email} onChange={(x) => setEmail(x.target.value)} placeholder="invite@exemple.fr" />
          </label>
        </div>
        <div className="cl-row3">
          <div className="cl-f">
            <span>Type</span>
            <Seg value={kind === 'off' ? 'Off' : 'Direct'} options={['Direct', 'Off']} disabled={!!e} onChange={(v) => setKind(v === 'Off' ? 'off' : 'direct')} />
          </div>
          <label className="cl-f">
            <span>Émission</span>
            <input className="cl-inp" list="cl-shows" value={show} onChange={(x) => setShow(x.target.value)} />
            <datalist id="cl-shows">
              {shows.map((x) => (
                <option key={x} value={x} />
              ))}
            </datalist>
          </label>
          <div className="cl-f">
            <span>Antenne</span>
            {at(airDay, setAirDay, airTime, setAirTime)}
          </div>
        </div>
        {kind === 'direct' && (
          <div className="cl-row2">
            <div className="cl-f">
              <span>Canal</span>
              <Seg value={target ? String(target) : 'Attente'} options={['Attente', '1', '2', '3', '4']} onChange={(v) => setTarget(v === 'Attente' ? 0 : Number(v))} />
            </div>
            <div className="cl-f">
              <span>Format</span>
              <Seg<Fmt> value={fmt} options={['16:9', '9:16']} onChange={setFmt} />
            </div>
          </div>
        )}
        <div className="cl-times">
          <span className="cl-lbl">Mail</span>
          {e?.mailed ? (
            <span className="cl-t2">Envoyé {when(e.mailed)}</span>
          ) : (
            <Seg
              value={sendC === 'now' ? 'Maintenant' : sendC === 'at' ? 'Heure' : 'Aucun'}
              options={['Maintenant', 'Heure', 'Aucun']}
              disabled={!me.rights.invite}
              onChange={(v) => setSendC(v === 'Maintenant' ? 'now' : v === 'Heure' ? 'at' : 'none')}
            />
          )}
          {sendC === 'at' && !e?.mailed ? <input className="cl-inp cl-mono cl-t" type="time" disabled={!me.rights.invite} value={sendT} onChange={(x) => setSendT(x.target.value)} /> : <span />}
          {e?.mailed ? <span /> : res(sendC === 'none' || !email ? null : sendAt)}

          <span className="cl-lbl">Ouvre</span>
          <Seg
            value={{ now: 'Maintenant', '60': '1 h avant', '30': '30 min avant', at: 'Heure' }[openC]}
            options={['Maintenant', '1 h avant', '30 min avant', 'Heure']}
            onChange={(v) => setOpenC(({ Maintenant: 'now', '1 h avant': '60', '30 min avant': '30', Heure: 'at' } as Record<string, OpenC>)[v])}
          />
          {openC === 'at' ? at(openD, setOpenD, openT, setOpenT) : <span />}
          {res(opens)}

          <span className="cl-lbl">Ferme</span>
          <Seg
            value={{ '60': '1 h après', '120': '2 h après', '240': '4 h après', eod: 'Fin de journée', at: 'Heure' }[closeC]}
            options={['1 h après', '2 h après', '4 h après', 'Fin de journée', 'Heure']}
            onChange={(v) => setCloseC(({ '1 h après': '60', '2 h après': '120', '4 h après': '240', 'Fin de journée': 'eod', Heure: 'at' } as Record<string, CloseC>)[v])}
          />
          {closeC === 'at' ? at(closeD, setCloseD, closeT, setCloseT) : <span />}
          {res(closes)}
        </div>
        {e?.link && <LinkBox id={e.id} link={e.link} />}
      </div>
    </Modal>
  );
}
