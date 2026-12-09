// Essai Playwright (Chromium) en démo : tests/e2e/demo.sh lancé à côté ; node <ce fichier> <dossier des captures>.
const { chromium } = require('playwright');
const OUT = process.argv[2];
const R = 'http://127.0.0.1:8107';
const api = async (m, p, b) => {
  const r = await fetch(R + p, { method: m, headers: b ? { 'content-type': 'application/json' } : {}, body: b ? JSON.stringify(b) : undefined });
  const t = await r.text();
  if (!r.ok) throw new Error(`${m} ${p} ${r.status} ${t}`);
  return t ? JSON.parse(t) : null;
};
(async () => {
  const lea = await api('POST', '/api/invites', { name: 'Léa Garnier', show: 'France Soir', target: 0, fmt: '16:9', opens: 'now', closes: '120', send: 'none' });
  const b = await chromium.launch({ args: ['--use-fake-ui-for-media-stream', '--use-fake-device-for-media-stream', '--autoplay-policy=no-user-gesture-required'] });
  const errs = [];
  const desk = await b.newContext({ viewport: { width: 1280, height: 760 }, deviceScaleFactor: 1, ignoreHTTPSErrors: true, locale: 'fr-FR' });
  const p = await desk.newPage();
  p.on('console', (m) => m.type() === 'error' && errs.push('guest: ' + m.text()));
  await p.goto(lea.link);
  await p.click('text=Commencer');
  await p.click('button:has-text("Oui")');
  await p.waitForSelector('button:has-text("Continuer"):not([disabled])', { timeout: 20000 });
  await p.click('button:has-text("Continuer")');
  await p.click('button:has-text("Oui")');
  await p.waitForSelector('button:has-text("Continuer"):not([disabled])', { timeout: 30000 });
  await p.click('button:has-text("Continuer")');
  await p.waitForSelector("text=C'est prêt");
  const st = await api('GET', '/api/state');
  const g = st.waiting.find((x) => x.name === 'Léa Garnier');
  await api('POST', '/api/place', { guest: g.id, ch: 4 });
  const rc = await b.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 1, locale: 'fr-FR' });
  const r = await rc.newPage();
  r.on('console', (m) => m.type() === 'error' && errs.push('régie: ' + m.text()));
  await r.goto(R + '/?p=ch');
  await r.waitForSelector('.cl-ch');
  await r.waitForTimeout(2000);
  // Parler au canal 4, verrouillé d'un double-clic.
  await r.locator('.cl-ch').nth(3).locator('.cl-act', { hasText: 'Parler' }).dblclick();
  await r.waitForTimeout(1500);
  await r.screenshot({ path: `${OUT}/r-integre.png` });
  await p.waitForSelector('.g-bubble', { timeout: 5000 });
  await p.screenshot({ path: `${OUT}/g-desk-regie-parle.png` });
  console.log('bulle chez l\'invité :', await p.locator('.g-bubble').innerText());
  console.log('erreurs console :', errs.length ? errs : 'aucune');
  await b.close();
})().catch((e) => { console.error(e); process.exit(1); });
