// La coquille : la barre du haut (titre au centre, heure, personne), le rail des trois pages.
import { useEffect, useRef, useState } from 'react';
import { Columns4, Mail, Video } from 'lucide-react';
import { ServerClock, TopBar, UserMenu, setLang, setTheme, type ThemePref } from '@strata/ui';
import { api } from './api';
import { Channels } from './Channels';
import { InviteModal } from './InviteModal';
import { Invites } from './Invites';
import { connect, useLive } from './live';
import { Off } from './Off';
import type { Me } from './types';

export type Page = 'ch' | 'off' | 'iv';

const PAGES: [Page, string][] = [
  ['ch', 'Canaux'],
  ['off', 'Off'],
  ['iv', 'Invitations'],
];
const KEY = 'call.page';

function stored(): Page {
  try {
    const q = new URLSearchParams(location.search).get('p') ?? localStorage.getItem(KEY);
    return PAGES.some(([p]) => p === q) ? (q as Page) : 'ch';
  } catch {
    return 'ch';
  }
}

export function App() {
  const [me, setMe] = useState<Me | null>(null);
  useEffect(() => {
    api<Me>('GET', '/api/me')
      .then((m) => {
        setLang(m.user.lang || 'fr');
        if (m.user.theme) setTheme(m.user.theme as ThemePref);
        setMe(m);
        connect();
      })
      .catch(() => setTimeout(() => location.reload(), 3000));
    // Ses droits et les accès du poste ont pu changer.
    const id = setInterval(() => void api<Me>('GET', '/api/me').then(setMe, () => undefined), 30_000);
    return () => clearInterval(id);
  }, []);
  if (!me) return null;
  return <Main me={me} />;
}

function Main({ me }: { me: Me }) {
  const [page, setPage] = useState<Page>(stored);
  const [inviting, setInviting] = useState<'direct' | 'off' | null>(null);
  const s = useLive((l) => l.s);
  const offset = useRef(0);
  useEffect(() => {
    if (s) offset.current = s.now - Date.now();
  }, [s]);
  const open = (p: Page) => {
    setPage(p);
    try {
      localStorage.setItem(KEY, p);
    } catch {
      /* rien */
    }
  };
  const icon = (p: Page) => (p === 'ch' ? <Columns4 size={19} /> : p === 'off' ? <Video size={19} /> : <Mail size={19} />);
  const may = me.rights;
  const pages = PAGES.filter(([p]) => (p === 'off' ? may.off || may.offListen || may.offDelete : p === 'iv' ? may.invite || may.inviteEdit || may.contacts : true));
  return (
    <div className="cl-app">
      <TopBar
        module="Call"
        end={
          <>
            <ServerClock name={me.server} now={() => Date.now() + offset.current} />
            <UserMenu name={me.user.display || me.user.name} role={me.user.admin ? 'Administrateur des serveurs' : undefined} named onSignOut={() => (location.href = me.cockpit ? `${me.cockpit}?logout=1` : '/')} />
          </>
        }
      >
        <div className="cl-title">{PAGES.find(([p]) => p === page)![1]}</div>
      </TopBar>
      <div className="cl-body">
        <aside className="cl-rail">
          {pages.map(([p, label]) => (
            <button key={p} type="button" className={page === p ? 'on' : ''} title={label} aria-label={label} onClick={() => open(p)}>
              {icon(p)}
            </button>
          ))}
        </aside>
        <main className="cl-main">
          {!s ? null : page === 'ch' ? (
            <Channels s={s} me={me} onInvite={() => setInviting('direct')} />
          ) : page === 'off' ? (
            <Off s={s} me={me} onInvite={() => setInviting('off')} />
          ) : (
            <Invites s={s} me={me} onInvite={() => setInviting('direct')} />
          )}
        </main>
      </div>
      {inviting && s && <InviteModal s={s} me={me} kind={inviting} onClose={() => setInviting(null)} />}
    </div>
  );
}
