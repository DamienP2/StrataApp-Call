// Les invitations : la liste avec leurs heures et leur état, le lien, le QR code, renvoyer,
// révoquer ; le journal des connexions des invités.
import { useEffect, useState } from 'react';
import { Ban, Copy, Plus, QrCode, Send, Trash2 } from 'lucide-react';
import { Modal, confirmDialog, toast } from '@strata/ui';
import { api, when } from './api';
import { AccessWarning, Checks } from './Channels';
import { InviteModal, LinkBox, copy } from './InviteModal';
import type { Invite, InviteState, Me, State } from './types';

type Day = 'today' | 'next' | 'past';
type Tab = 'all' | 'direct' | 'off' | 'test' | 'ready' | 'log';

const LABEL: Record<InviteState, string> = {
  created: 'Créée',
  scheduled: 'Programmée',
  sent: 'Envoyée',
  active: 'Active',
  test: 'En test',
  ready: 'Prêt',
  connected: 'Connecté',
  expired: 'Expirée',
  revoked: 'Révoquée',
};
const TONE: Record<InviteState, string> = {
  created: '',
  scheduled: '',
  sent: 'blue',
  active: 'blue',
  test: 'warn',
  ready: 'ok',
  connected: 'ok',
  expired: 'grey',
  revoked: 'grey',
};

interface Entry {
  at: number;
  ip: string;
  invite: string;
  name: string;
  result: string;
}
const RESULT: Record<string, string> = {
  accepted: 'Acceptée',
  refused: 'Refusée',
  early: 'Trop tôt',
  expired: 'Expirée',
  revoked: 'Révoquée',
  taken: 'Déjà ouverte',
  limited: 'Limitée',
  blocked: 'Bloquée',
  relay: 'Relais',
};

function sameDay(a: number, b: number) {
  return new Date(a).toDateString() === new Date(b).toDateString();
}

export function Invites({ s, me, onInvite }: { s: State; me: Me; onInvite: () => void }) {
  const [day, setDay] = useState<Day>('today');
  const may = me.rights;
  const [tab, setTab] = useState<Tab>(may.invite || may.inviteEdit ? 'all' : 'log');
  const [edit, setEdit] = useState<Invite | null>(null);
  const [qr, setQr] = useState<{ id: string; name: string; link: string } | null>(null);
  const [log, setLog] = useState<Entry[]>([]);
  const now = s.now;

  useEffect(() => {
    if (tab !== 'log') return;
    let alive = true;
    const load = () =>
      api<{ entries: Entry[] }>('GET', '/api/connections')
        .then((r) => alive && setLog(r.entries))
        .catch(() => {});
    void load();
    const t = setInterval(load, 4000);
    return () => {
      alive = false;
      clearInterval(t);
    };
  }, [tab]);

  const ref = (i: Invite) => i.air ?? i.opens;
  const inDay = (i: Invite) =>
    day === 'today'
      ? sameDay(ref(i), now) || (i.opens <= now && now < i.closes)
      : day === 'next'
        ? ref(i) > now && !sameDay(ref(i), now)
        : i.closes <= now && !sameDay(ref(i), now);
  const days = s.invites.filter(inDay);
  const rows = days
    .filter((i) =>
      tab === 'direct' ? i.kind === 'direct' : tab === 'off' ? i.kind === 'off' : tab === 'test' ? i.state === 'test' : tab === 'ready' ? i.state === 'ready' || i.state === 'connected' : true,
    )
    .sort((a, b) => (day === 'past' ? ref(b) - ref(a) : ref(a) - ref(b)));
  const count = (f: (i: Invite) => boolean) => days.filter(f).length;

  const link = async (i: Invite) => (await api<{ link: string }>('GET', `/api/invites/${i.id}/link`)).link;
  const fail = (e: Error) => toast(e.message, 'error');
  const live = (i: Invite) => i.state !== 'revoked' && i.state !== 'expired';

  return (
    <div className="cl-page">
      <div className="cl-bar">
        {tab !== 'log' && (
          <div className="cl-seg">
            {(
              [
                ['today', "Aujourd'hui"],
                ['next', 'À venir'],
                ['past', 'Passées'],
              ] as [Day, string][]
            ).map(([d, l]) => (
              <button key={d} type="button" className={day === d ? 'on' : ''} onClick={() => setDay(d)}>
                {l}
              </button>
            ))}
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
      <div className="cl-scroll">
        {tab === 'log' ? (
          <div className="cl-card">
            <table>
              <thead>
                <tr>
                  <th>Heure</th>
                  <th>Invité</th>
                  <th>Adresse</th>
                  <th>Résultat</th>
                </tr>
              </thead>
              <tbody>
                {log.map((e, k) => (
                  <tr key={k} className="cl-static">
                    <td className="cl-mono">{when(e.at)}</td>
                    <td>{e.name || <span className="cl-muted">—</span>}</td>
                    <td className="cl-mono cl-t2">{e.ip}</td>
                    <td>
                      <span className="cl-st">
                        <span className={`cl-dot ${e.result === 'accepted' ? 'ok' : e.result === 'early' ? '' : 'warn'}`} />
                        {RESULT[e.result] ?? e.result}
                      </span>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
            {!log.length && <div className="cl-none">—</div>}
          </div>
        ) : (
          <div className="cl-card">
            <table>
              <thead>
                <tr>
                  <th>Invité</th>
                  <th>Émission</th>
                  <th>Antenne</th>
                  <th>Canal</th>
                  <th>Mail</th>
                  <th>Ouvre</th>
                  <th>Ferme</th>
                  <th>Test</th>
                  <th>État</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {rows.map((i) => (
                  <tr key={i.id} onClick={() => live(i) && may.inviteEdit && link(i).then((l) => setEdit({ ...i, link: l })).catch(fail)}>
                    <td>
                      <b className="cl-name">{i.name}</b>
                      {i.role && <span className="cl-muted"> · {i.role}</span>}
                      {i.ext && <span className="cl-tag cl-ml">{i.by || 'Newsroom'}</span>}
                    </td>
                    <td>{i.show}</td>
                    <td className="cl-mono">{when(i.air)}</td>
                    <td>{i.kind === 'off' ? <span className="cl-tag">Off</span> : i.channel ? `Canal ${i.channel}` : i.target ? `Auto → ${i.target}` : 'Attente'}</td>
                    <td className="cl-mono cl-t2">
                      {i.mailed ? when(i.mailed) : i.sendAt ? <span className="cl-muted">{when(i.sendAt)}</span> : i.email ? '' : '—'}
                      {i.mailError && <span className="cl-warn-text" title={i.mailError}> !</span>}
                    </td>
                    <td className="cl-mono cl-t2">{when(i.opens)}</td>
                    <td className="cl-mono cl-t2">{when(i.closes)}</td>
                    <td>{i.tests ? <Checks g={{ tests: i.tests, cam: true, mic: true } as never} device={false} /> : null}</td>
                    <td>
                      <span className="cl-st">
                        <span className={`cl-dot ${TONE[i.state]}`} />
                        {LABEL[i.state]}
                      </span>
                    </td>
                    <td className="cl-right" onClick={(e) => e.stopPropagation()}>
                      {live(i) && (
                        <>
                          <button type="button" className="cl-ib" title="Copier le lien" onClick={() => link(i).then(copy).catch(fail)}>
                            <Copy />
                          </button>
                          <button type="button" className="cl-ib" title="QR code" onClick={() => link(i).then((l) => setQr({ id: i.id, name: i.name, link: l })).catch(fail)}>
                            <QrCode />
                          </button>
                          {i.email && s.mail && may.invite && (
                            <button
                              type="button"
                              className="cl-ib"
                              title={i.mailed ? 'Renvoyer' : 'Envoyer'}
                              onClick={() =>
                                api('POST', `/api/invites/${i.id}/send`)
                                  .then(() => toast('E-mail envoyé'))
                                  .catch(fail)
                              }
                            >
                              <Send />
                            </button>
                          )}
                          {may.inviteEdit && <button
                            type="button"
                            className="cl-ib"
                            title="Révoquer"
                            onClick={async () => {
                              if (await confirmDialog({ title: `Révoquer l'invitation de ${i.name} ?`, confirm: 'Révoquer', danger: true }))
                                api('POST', `/api/invites/${i.id}/revoke`).catch(fail);
                            }}
                          >
                            <Ban />
                          </button>}
                        </>
                      )}
                      {!live(i) && may.inviteEdit && (
                        <button
                          type="button"
                          className="cl-ib"
                          title="Supprimer"
                          onClick={() => api('DELETE', `/api/invites/${i.id}`).catch(fail)}
                        >
                          <Trash2 />
                        </button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
            {!rows.length && <div className="cl-none">—</div>}
          </div>
        )}
      </div>
      <div className="cl-tabs">
        {(
          [
            ['all', 'Toutes', days.length],
            ['direct', 'Direct', count((i) => i.kind === 'direct')],
            ['off', 'Off', count((i) => i.kind === 'off')],
            ['test', 'En test', count((i) => i.state === 'test')],
            ['ready', 'Prêts', count((i) => i.state === 'ready' || i.state === 'connected')],
            ['log', 'Journal', null],
          ] as [Tab, string, number | null][]
        ).filter(([t]) => (t === 'log' ? may.contacts : may.invite || may.inviteEdit)).map(([t, l, n]) => (
          <button key={t} type="button" className={tab === t ? 'on' : ''} onClick={() => setTab(t)}>
            {l} {n !== null && <small>{n}</small>}
          </button>
        ))}
      </div>
      {edit && <InviteModal s={s} me={me} kind={edit.kind} edit={edit} onClose={() => setEdit(null)} />}
      {qr && (
        <Modal title={qr.name} onClose={() => setQr(null)}>
          <LinkBox id={qr.id} link={qr.link} />
        </Modal>
      )}
    </div>
  );
}
