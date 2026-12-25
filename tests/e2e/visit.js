// Le test de l'invité, tel qu'il le fait : tout sur un écran. Rend ce qui est lu de la connexion.
// `shot(nom)` : une capture à chaque moment.
exports.passTest = async (p, shot = async () => {}, ms = 40000) => {
  await p.waitForSelector('.g-test');
  // La fausse source de Chromium donne une image et un bip : caméra et micro se valident seuls.
  await p.waitForSelector('.g-card:has-text("Caméra")[data-state=ok]', { timeout: 20000 });
  await p.waitForSelector('.g-card:has-text("Micro")[data-state=ok]', { timeout: 20000 });
  if (await p.locator('.g-big').isEnabled()) throw new Error('« Rejoindre » actif avant le test du casque');
  await p.click('.g-play');
  await p.waitForTimeout(700);
  await shot('son');
  await p.click('button:has-text("Oui")');
  await p.waitForSelector('.g-big:not([disabled])', { timeout: ms });
  await shot('fini');
  const net = (await p.locator('.g-net').innerText()).replace(/\n+/g, ' ');
  await p.click('text=Rejoindre');
  return net;
};
