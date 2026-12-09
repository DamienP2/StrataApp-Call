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
const UA = 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1';
(async () => {
  const now = Date.now();
  const lea = await api('POST', '/api/invites', { name: 'Léa Garnier', role: 'Chercheuse', show: 'France Soir', air: now + 30 * 60000, target: 0, fmt: '16:9', opens: 'now', closes: '120', send: 'none' });
  const tom = await api('POST', '/api/invites', { name: 'Tom Bernard', show: 'Le Débat', air: now + 3 * 3600000, opens: '60', closes: '120', send: 'none' });
  const old = await api('POST', '/api/invites', { name: 'Ana Costa', show: 'Le Débat', opens: 'now', closes: '60', send: 'none' });
  await api('PATCH', `/api/invites/${old.id}`, { opens: now - 3 * 3600000, closes: now - 3600000 });
  const oldLink = (await api('GET', `/api/invites/${old.id}/link`)).link;
  const b = await chromium.launch({ args: ['--use-fake-ui-for-media-stream', '--use-fake-device-for-media-stream', '--autoplay-policy=no-user-gesture-required'] });
  const errs = [];
  const watch = (p, tag) => {
    p.on('console', (m) => m.type() === 'error' && errs.push(`${tag}: ${m.text()}`));
    p.on('pageerror', (e) => errs.push(`${tag} PAGEERR ${e.message}`));
  };
  const phone = await b.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 1, isMobile: true, hasTouch: true, userAgent: UA, ignoreHTTPSErrors: true, locale: 'fr-FR' });
  const p = await phone.newPage();
  watch(p, 'phone');
  await p.goto(lea.link);
  await p.waitForSelector('text=Bonjour Léa');
  await p.screenshot({ path: `${OUT}/g-1-bienvenue.png` });
  await p.click('text=Commencer');
  await p.waitForSelector('text=/Vous voyez-vous/');
  await p.waitForTimeout(1200);
  await p.screenshot({ path: `${OUT}/g-2-camera.png` });
  await p.click('button:has-text("Oui")');
  await p.waitForSelector('text=Dites quelques mots');
  await p.waitForTimeout(1500);
  await p.screenshot({ path: `${OUT}/g-3-micro.png` });
  // La fausse source sonore de Chromium émet un bip : le micro se valide seul.
  await p.waitForSelector('button:has-text("Continuer"):not([disabled])', { timeout: 20000 });
  await p.click('button:has-text("Continuer")');
  await p.waitForSelector('text=/Entendez-vous la musique/');
  await p.screenshot({ path: `${OUT}/g-4-son.png` });
  await p.click('button:has-text("Oui")');
  await p.waitForSelector('text=Connexion');
  await p.waitForSelector('button:has-text("Continuer"):not([disabled])', { timeout: 30000 });
  await p.screenshot({ path: `${OUT}/g-5-reseau.png` });
  const net = await p.locator('.g-big-text').innerText().catch(() => '?');
  console.log('réseau :', net);
  await p.click('button:has-text("Continuer")');
  await p.waitForSelector('text=Tournez votre téléphone');
  await p.screenshot({ path: `${OUT}/g-6-tournez.png` });
  await p.setViewportSize({ width: 844, height: 390 });
  await p.waitForSelector('text=C\'est prêt');
  await p.waitForTimeout(1500);
  await p.screenshot({ path: `${OUT}/g-7-pret.png` });
  let st = await api('GET', '/api/state');
  const g = st.waiting.find((x) => x.name === 'Léa Garnier');
  console.log('régie : Léa en attente, prête =', g && g.ready, 'tests =', JSON.stringify(g && g.tests), 'portrait =', g && g.portrait);
  // La régie la met sur le canal 1 (à l'antenne en démo).
  await api('POST', '/api/place', { guest: g.id, ch: 1 });
  await p.waitForSelector('.g-onair', { timeout: 5000 });
  await p.waitForTimeout(2500);
  await p.screenshot({ path: `${OUT}/g-8-antenne.png` });
  // Couper la caméra, puis demander à la rallumer.
  await api('POST', `/api/guests/${g.id}/device`, { k: 'cam', on: false });
  await p.waitForTimeout(500);
  await api('POST', `/api/guests/${g.id}/device`, { k: 'cam', on: true });
  await p.waitForSelector('text=La régie veut allumer votre caméra');
  await p.screenshot({ path: `${OUT}/g-9-autorisation.png` });
  await p.click('button:has-text("Autoriser")');
  await p.waitForTimeout(800);
  st = await api('GET', '/api/state');
  const g2 = st.channels[0].guest;
  console.log('après accord : canal 1 =', g2 && g2.name, 'caméra =', g2 && g2.cam, 'stats =', JSON.stringify(g2 && g2.stats));
  // Une deuxième ouverture du même lien est refusée.
  const p2 = await (await b.newContext({ ignoreHTTPSErrors: true })).newPage();
  await p2.goto(lea.link);
  await p2.waitForSelector('h1');
  console.log('même lien, 2e ouverture :', await p2.locator('h1').innerText());
  // Remettre Claire.
  await api('POST', '/api/place', { guest: 'claire', ch: 1 });
  // Ordinateur
  const desk = await b.newContext({ viewport: { width: 1280, height: 760 }, deviceScaleFactor: 1, ignoreHTTPSErrors: true, locale: 'fr-FR' });
  const d = await desk.newPage();
  watch(d, 'desk');
  await d.goto(tom.link);
  await d.waitForSelector('h1');
  console.log('lien pas encore ouvert :', (await d.locator('.g-screen').innerText()).replace(/\n+/g, ' · '));
  await d.screenshot({ path: `${OUT}/g-tot.png` });
  await d.goto(oldLink);
  await d.waitForSelector('h1');
  console.log('lien expiré :', await d.locator('h1').innerText());
  await d.screenshot({ path: `${OUT}/g-expire.png` });
  await d.goto(lea.link.replace(/\/j\/.*/, '/j/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'));
  await d.waitForSelector('h1');
  console.log('lien inconnu :', await d.locator('h1').innerText());
  // Quitter
  await p.setViewportSize({ width: 844, height: 390 });
  await p.click('text=Quitter');
  await p.waitForSelector('text=Merci');
  console.log('quitter :', await p.locator('h1').innerText());
  // Le journal
  const log = await api('GET', '/api/connections');
  console.log('journal :', log.entries.slice(0, 6).map((e) => `${e.result}/${e.name || '-'}`).join(', '));
  console.log('erreurs console :', errs.length ? errs : 'aucune');
  await b.close();
})().catch((e) => { console.error(e); process.exit(1); });
