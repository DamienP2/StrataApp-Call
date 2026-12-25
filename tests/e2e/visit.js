// Le test de l'invité, tel qu'il le fait, étape par étape. Rend ce qui est lu de la connexion.
// `shot(nom)` : une capture à chaque étape.
exports.passTest = async (p, shot = async () => {}, ms = 40000) => {
  // La fausse source de Chromium donne une image et un bip : caméra et micro se valident seuls.
  for (const [k, name] of [['cam', 'camera'], ['mic', 'micro']]) {
    await p.waitForSelector(`[data-step=${k}] .g-foot .g-big:not([disabled])`, { timeout: 20000 });
    await shot(name);
    await p.click('text=Continuer');
  }
  await p.waitForSelector('text=/Vous entendez la musique/');
  await p.waitForTimeout(700);
  await shot('casque');
  await p.click('button:has-text("Oui")');
  await p.waitForSelector('[data-step=net] .g-foot .g-big:not([disabled])', { timeout: ms });
  await shot('connexion');
  const net = `${await p.locator('.g-step h1').innerText()} ${await p.locator('.g-net').innerText()}`;
  await p.click('text=Rejoindre');
  return net;
};
