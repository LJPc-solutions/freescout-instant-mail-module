// page.cjs URL OUTDIR NAME: logs in, takes screenshots of the settings page of the module and of the modules.
const { chromium } = require('playwright');
(async () => {
  const [url, out, name] = process.argv.slice(2);
  const browser = await chromium.launch();
  const page = await browser.newPage({ viewport: { width: 1300, height: 760 } });
  page.setDefaultTimeout(10000);
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  await page.goto(url + '/login');
  await page.fill('#email', 'admin@example.test');
  await page.fill('#password', 'lab-password');
  await Promise.all([page.waitForNavigation(), page.press('#password', 'Enter')]);
  await page.goto(url + '/app-settings/ljpcinstantmailmodule');
  await page.screenshot({ path: `${out}/${name}-page.png` });
  const text = await page.$eval('.alert', e => e.innerText);
  await page.goto(url + '/modules/list');
  await page.screenshot({ path: `${out}/${name}-modules.png` });
  console.log(JSON.stringify({ text, errors }));
  await browser.close();
})();
