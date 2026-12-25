// Essai Playwright (Chromium) en démo : tests/e2e/demo.sh lancé à côté ; node <ce fichier> <dossier des captures>.
const { chromium } = require('playwright');
const OUT = process.argv[2];
(async () => {
  const b = await chromium.launch({ args: ['--use-fake-ui-for-media-stream', '--use-fake-device-for-media-stream'] });
  const ctx = await b.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 1, locale: 'fr-FR' });
  const p = await ctx.newPage();
  const errs = [];
  p.on('console', (m) => m.type() === 'error' && errs.push(m.text()));
  p.on('pageerror', (e) => errs.push('PAGEERR ' + e.message));
  await p.goto('http://127.0.0.1:8107/?p=ch');
  await p.waitForSelector('.cl-ch');
  await p.waitForTimeout(1500);
  await p.screenshot({ path: `${OUT}/r-canaux.png` });
  // Le retour du canal 1 : sa source, choisie ici
  const one = p.locator('.cl-ch').first();
  const state = async () => (await (await fetch('http://127.0.0.1:8107/api/state')).json()).channels;
  // Les listes d'un canal : 0 caméra, 1 micro, 2 image du retour, 3 son du retour.
  const pick = async (box, n, label) => {
    await box.locator('.cl-drop').nth(n).click();
    await p.waitForSelector('.st-dd-list');
    await p.screenshot({ path: `${OUT}/r-liste.png` });
    await p.locator('.st-dd-opt', { hasText: label }).first().click();
    await p.waitForTimeout(500);
  };
  await pick(one, 2, 'Kairos AUX 1');
  await pick(one, 3, 'N-1 Call 3');
  await pick(p.locator('.cl-bar'), 0, 'PGM');
  const c1 = (await state())[0];
  console.log('retour du canal 1 :', c1.ret, '·', c1.retAudio, '· matrice', c1.mx);
  if (c1.ret !== 'Kairos AUX 1' || c1.retAudio !== 'N-1 Call 3' || c1.mx !== 'PGM') throw new Error('source non reliée');
  await pick(one, 3, 'Intégré');
  if ((await state())[0].retAudio !== null) throw new Error('son non rendu');
  // Couper la caméra de l'invité, puis la redemander (la régie ne la rallume pas).
  const was = c1.guest.cam;
  await one.locator('.cl-dv').first().click();
  await p.waitForTimeout(500);
  const g1 = (await state())[0].guest;
  console.log('caméra du canal 1 :', was, '→', g1.cam);
  if (g1.cam === was) throw new Error('caméra inchangée');
  await one.locator('.cl-dv').first().click();
  await p.waitForTimeout(300);
  await p.screenshot({ path: `${OUT}/r-demande.png` });
  console.log('après la demande :', (await state())[0].guest.cam, (await state())[0].guest.asking);
  await p.waitForTimeout(3000);
  // Glisser Karim sur le canal 4
  await p.locator('.cl-wc', { hasText: 'Karim' }).dragTo(p.locator('.cl-ch').nth(3));
  await p.waitForTimeout(1200);
  const ch4 = await p.locator('.cl-ch').nth(3).locator('.cl-hd').innerText();
  console.log('canal 4 après glisser :', ch4.replace(/\n/g, ' '));
  // Échange : Karim (4) vers 1
  await p.locator('.cl-ch').nth(3).locator('.cl-vid').first().dragTo(p.locator('.cl-ch').nth(0));
  await p.waitForTimeout(1200);
  console.log('canal 1/4 après échange :', (await p.locator('.cl-ch').nth(0).locator('.cl-hd b').innerText()), '/', (await p.locator('.cl-ch').nth(3).locator('.cl-hd b').innerText()));
  // Retour en attente
  await p.locator('.cl-ch').nth(0).locator('.cl-vid').first().dragTo(p.locator('.cl-lp'));
  await p.waitForTimeout(1000);
  await p.locator('.cl-ch').nth(3).locator('.cl-vid').first().dragTo(p.locator('.cl-ch').nth(0));
  await p.waitForTimeout(1000);
  console.log('canal 1 rétabli :', await p.locator('.cl-ch').nth(0).locator('.cl-hd b').innerText());
  // Équipement
  await p.locator('.cl-ch').nth(1).locator('.cl-ib').first().click();
  await p.waitForSelector('.st-modal');
  await p.waitForTimeout(400);
  await p.screenshot({ path: `${OUT}/r-equipement.png` });
  await p.keyboard.press('Escape');
  // Invitation
  await p.locator('.cl-bar .st-btn.primary').click();
  await p.waitForSelector('.st-modal');
  await p.fill('input[placeholder="Prénom Nom"]', 'Léa Garnier');
  await p.waitForTimeout(300);
  await p.screenshot({ path: `${OUT}/r-invitation.png` });
  await p.keyboard.press('Escape');
  // Off
  await p.goto('http://127.0.0.1:8107/?p=off');
  await p.waitForTimeout(1500);
  await p.screenshot({ path: `${OUT}/r-off.png` });
  await p.getByRole('button', { name: 'Rejoindre' }).click();
  await p.waitForTimeout(2500);
  await p.locator('.cl-cb.recb').click();
  await p.waitForTimeout(2200);
  await p.screenshot({ path: `${OUT}/r-off-rec.png` });
  await p.locator('.cl-cb.recb').click();
  await p.waitForTimeout(800);
  // Invitations
  await p.goto('http://127.0.0.1:8107/?p=iv');
  await p.waitForTimeout(1200);
  await p.screenshot({ path: `${OUT}/r-invitations.png` });
  await p.locator('tbody tr', { hasText: 'Karim' }).click();
  await p.waitForSelector('.st-modal');
  await p.waitForTimeout(500);
  await p.screenshot({ path: `${OUT}/r-invitation-edit.png` });
  await p.keyboard.press('Escape');
  await p.getByRole('button', { name: /Journal/ }).click();
  await p.waitForTimeout(800);
  await p.screenshot({ path: `${OUT}/r-journal.png` });
  // Mode intégré
  console.log('erreurs console :', errs.length ? errs : 'aucune');
  await b.close();
})().catch((e) => { console.error(e); process.exit(1); });
