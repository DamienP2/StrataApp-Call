// Essai Playwright (Chromium) en démo : tests/e2e/demo.sh lancé à côté ; node <ce fichier> <dossier des captures>.
// L'invité recharge sa page : pendant le test (il reprend à la même étape), sur un canal (il y reste,
// sans refaire le test) ; il ferme son onglet et rouvre son lien ; un autre navigateur est refusé ; raccroché, il part.
const { chromium } = require('playwright');
const OUT = process.argv[2];
const R = 'http://127.0.0.1:8107';
const api = async (m, p, b) => {
  const r = await fetch(R + p, { method: m, headers: b ? { 'content-type': 'application/json' } : {}, body: b ? JSON.stringify(b) : undefined });
  const t = await r.text();
  if (!r.ok) throw new Error(`${m} ${p} ${r.status} ${t}`);
  return t ? JSON.parse(t) : null;
};
const ok = (c, m) => {
  if (!c) throw new Error(m);
  console.log('ok :', m);
};
const until = async (f, m, ms = 15000) => {
  const t0 = Date.now();
  for (;;) {
    const v = await f();
    if (v) return ok(true, `${m} (${((Date.now() - t0) / 1000).toFixed(1)} s)`);
    if (Date.now() - t0 > ms) throw new Error(m);
    await new Promise((r) => setTimeout(r, 200));
  }
};
(async () => {
  const lea = await api('POST', '/api/invites', { name: 'Léa Garnier', show: 'France Soir', target: 0, fmt: '16:9', opens: 'now', closes: '120', send: 'none' });
  const b = await chromium.launch({ args: ['--use-fake-ui-for-media-stream', '--use-fake-device-for-media-stream'] });
  const errs = [];
  const ctx = await b.newContext({ viewport: { width: 1280, height: 720 }, ignoreHTTPSErrors: true, locale: 'fr-FR', permissions: ['camera', 'microphone'] });
  const open = async () => {
    const p = await ctx.newPage();
    p.on('pageerror', (e) => errs.push(e.message));
    await p.goto(lea.link);
    return p;
  };
  const me = async () => {
    const s = await api('GET', '/api/state');
    const c = s.channels.find((x) => x.guest?.name === 'Léa Garnier');
    return c ? { ...c.guest, ch: c.n } : s.waiting.find((x) => x.name === 'Léa Garnier');
  };
  let p = await open();
  await p.click('text=Commencer');
  for (const k of ['cam', 'mic']) {
    await p.waitForSelector(`[data-step=${k}] .g-foot .g-big:not([disabled])`, { timeout: 20000 });
    await p.click('text=Continuer');
  }
  await p.waitForSelector('[data-step=spk]');
  await p.reload();
  await p.waitForSelector('[data-step=spk]');
  ok(true, 'rechargée pendant le test : à la même étape');
  await p.click('[aria-label=Micro]');
  await p.waitForSelector('[data-step=mic]');
  await p.click('text=Continuer');
  ok(true, 'revenu au micro, puis reparti');
  await p.click('button:has-text("Oui")');
  await p.waitForSelector('[data-step=net] .g-foot .g-big:not([disabled])', { timeout: 40000 });
  ok(!(await me()).ready, 'test fini, pas encore rejoint : pas prêt pour la régie');
  await p.click('text=Rejoindre');
  await p.waitForSelector("text=C'est prêt");
  await api('POST', '/api/channels/3/hang');
  await api('POST', '/api/place', { guest: (await me()).id, ch: 3 });
  await p.waitForSelector('.g-bar');
  await p.reload();
  await p.waitForSelector('.g-stage', { timeout: 10000 });
  ok(!(await p.locator('text=Commencer').count()), 'rechargée sur un canal : en direct, sans test');
  await p.waitForSelector('.g-link-lost', { state: 'detached', timeout: 15000 });
  await until(async () => (await me())?.linked && !(await me()).away, 'lien média rétabli');
  let g = await me();
  ok(g.ch === 3 && g.ready, 'toujours sur le canal 3, test gardé');
  await p.screenshot({ path: `${OUT}/r-1-reprise.png` });
  // Un autre navigateur, sa page toujours ouverte : refusé.
  const c2 = await b.newContext({ ignoreHTTPSErrors: true });
  const q = await c2.newPage();
  await q.goto(lea.link);
  await q.waitForSelector('text=Déjà ouvert ailleurs');
  ok(true, 'un autre navigateur : refusé');
  // Onglet fermé : sa place l'attend ; il rouvre son lien.
  await p.close();
  await until(async () => (await me())?.away, 'onglet fermé : place gardée');
  ok((await me()).ch === 3, 'canal 3 gardé');
  p = await open();
  await p.waitForSelector('.g-stage', { timeout: 10000 });
  await until(async () => (await me())?.linked, 'lien rouvert : de retour');
  // Raccroché : il part pour de bon ; il revient au début.
  await api('POST', '/api/channels/3/hang');
  await p.waitForSelector('text=Merci');
  ok(!(await me()), 'raccroché : parti');
  await p.reload();
  await p.waitForSelector('text=Commencer');
  ok(true, 'après un raccrochage : le test recommence');
  // Absent en attente, raccroché par la régie.
  await p.click('text=Commencer');
  await p.waitForSelector('[data-step=cam]');
  await p.close();
  await until(async () => (await me())?.away, 'absent en attente');
  await api('POST', `/api/guests/${(await me()).id}/hang`);
  ok(!(await me()), 'absent raccroché : parti');
  ok(!errs.length, `aucune erreur de page ${errs.join(' | ')}`);
  await b.close();
})().catch((e) => {
  console.error('ÉCHEC', e.message);
  process.exit(1);
});
