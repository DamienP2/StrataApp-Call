// Essai Playwright à travers un vrai Core : l'invité entre SANS compte Strata par le relais du Core
// (`[relay] public = ["/j/"]`, port de Call + 10 000), alors que le port HTTPS public de Call est pris.
// Lancer : le Core (Call actif dans ses applis), Call en démo, puis
//   CORE=http://127.0.0.1:8080 APP=http://127.0.0.1:18107 CORE_USER=… CORE_PASS=… node core.js <captures>
const { chromium } = require('playwright');
const OUT = process.argv[2];
const CORE = process.env.CORE || 'http://127.0.0.1:8080';
const APP = process.env.APP || 'http://127.0.0.1:18107';
const UA = 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1';
const ok = (c, m) => {
  if (!c) throw new Error(m);
  console.log('ok :', m);
};
(async () => {
  const b = await chromium.launch({ args: ['--use-fake-ui-for-media-stream', '--use-fake-device-for-media-stream', '--autoplay-policy=no-user-gesture-required'] });
  const errs = [];
  const watch = (p, tag) => {
    p.on('console', (m) => m.type() === 'error' && errs.push(`${tag}: ${m.text()}`));
    p.on('pageerror', (e) => errs.push(`${tag} PAGEERR ${e.message}`));
  };
  // Sans session : la régie est fermée, la page de l'invité est ouverte.
  const anon = await b.newContext({ ignoreHTTPSErrors: true });
  const a = await anon.newPage();
  const r0 = await a.goto(APP + '/');
  ok(a.url().startsWith(CORE) || r0.status() === 401, `régie sans session → connexion du Core (${a.url()})`);
  ok((await anon.request.get(APP + '/api/state')).status() === 401, 'API de la régie sans session → 401');
  // La régie, connectée au Core.
  const regie = await b.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 1, locale: 'fr-FR', ignoreHTTPSErrors: true });
  const login = await regie.request.post(CORE + '/api/auth/login', {
    data: { username: process.env.CORE_USER, password: process.env.CORE_PASS },
    headers: { origin: CORE },
  });
  ok(login.ok(), 'connexion de la régie au Core');
  const r = await regie.newPage();
  watch(r, 'régie');
  await r.goto(APP + '/');
  await r.waitForSelector('.cl-access');
  const warn = await r.locator('.cl-access').first().innerText();
  ok(/par le Core/.test(warn), `accès : ${warn}`);
  await r.screenshot({ path: `${OUT}/core-regie.png` });
  const api = async (m, p, body) =>
    r.evaluate(
      async ([m, p, body]) => {
        const x = await fetch(p, { method: m, headers: body ? { 'content-type': 'application/json' } : {}, body: body ? JSON.stringify(body) : undefined });
        const t = await x.text();
        if (!x.ok) throw new Error(`${m} ${p} ${x.status} ${t}`);
        return t ? JSON.parse(t) : null;
      },
      [m, p, body],
    );
  let st = await api('GET', '/api/state');
  ok(st.access.via === 'core', `liens par le Core : ${st.access.base}`);
  // Un canal libre, puis une invitation qui y va seule.
  await api('POST', '/api/channels/4/hang');
  const inv = await api('POST', '/api/invites', { name: 'Léa Garnier', show: 'France Soir', air: Date.now() + 1800000, target: 4, fmt: '16:9', opens: 'now', closes: '120', send: 'none' });
  ok(inv.link.startsWith(APP + '/j/'), `lien : ${inv.link.replace(/\/j\/.*/, '/j/…')}`);
  // L'invité : un autre navigateur, sans aucun cookie.
  const phone = await b.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 1, isMobile: true, hasTouch: true, userAgent: UA, locale: 'fr-FR', ignoreHTTPSErrors: true });
  const p = await phone.newPage();
  watch(p, 'invité');
  await p.goto(inv.link);
  ok(p.url() === inv.link, 'page de l\'invité ouverte sans connexion');
  await p.waitForSelector('text=Bonjour Léa');
  await p.screenshot({ path: `${OUT}/core-g1.png` });
  await p.click('text=Commencer');
  await p.waitForSelector('text=/Vous voyez-vous/');
  await p.click('button:has-text("Oui")');
  await p.waitForSelector('button:has-text("Continuer"):not([disabled])', { timeout: 20000 });
  await p.click('button:has-text("Continuer")');
  await p.waitForSelector('text=/Entendez-vous la musique/');
  await p.click('button:has-text("Oui")');
  await p.waitForSelector('button:has-text("Continuer"):not([disabled])', { timeout: 30000 });
  console.log('réseau :', await p.locator('.g-big-text').innerText().catch(() => '?'));
  await p.click('button:has-text("Continuer")');
  await p.waitForSelector('text=Tournez votre téléphone');
  await p.setViewportSize({ width: 844, height: 390 });
  await p.waitForSelector('img.g-ret', { timeout: 15000 });
  await p.waitForTimeout(2000);
  await p.screenshot({ path: `${OUT}/core-g2-canal.png` });
  st = await api('GET', '/api/state');
  const g = st.channels[3].guest;
  ok(g && g.name === 'Léa Garnier', `canal 4 : ${g && g.name}, tests ${JSON.stringify(g && g.tests)}`);
  await r.waitForTimeout(1000);
  await r.screenshot({ path: `${OUT}/core-regie-canal.png` });
  // Une deuxième ouverture du lien, toujours par le Core : refusée.
  const p2 = await (await b.newContext({ ignoreHTTPSErrors: true })).newPage();
  await p2.goto(inv.link);
  await p2.waitForSelector('h1');
  console.log('2e ouverture :', await p2.locator('h1').innerText());
  const log = await api('GET', '/api/connections');
  console.log('journal :', log.entries.slice(0, 3).map((e) => `${e.result}/${e.name || '-'}/${e.ip}`).join(', '));
  console.log('erreurs console :', errs.length ? errs : 'aucune');
  await b.close();
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
