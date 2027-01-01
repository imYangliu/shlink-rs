// Run with Playwright and its Chromium browser installed, after building web and shlink-rs.
const {chromium} = require('playwright');
const {spawn} = require('node:child_process');
const {randomUUID} = require('node:crypto');
const {createServer} = require('node:net');
const assert = require('node:assert/strict');
const path = require('node:path');
const {tmpdir} = require('node:os');
const {setTimeout: wait} = require('node:timers/promises');

async function test() {
  const socket = createServer();
  await new Promise(resolve => socket.listen(0,'127.0.0.1',resolve));
  const {port} = socket.address();
  await new Promise(resolve => socket.close(resolve));
  const host = '127.0.0.1';
  const domain = host + ':' + port;
  const origin = 'http://' + domain;
  const secret = randomUUID();
  const server = spawn(path.resolve(__dirname,'../target/debug/shlink-rs'),['serve'],{
    cwd:tmpdir(), env:{HOST:host,PORT:String(port),DEFAULT_DOMAIN:domain,INITIAL_API_KEY:secret,
      WEB_UI_DIR:path.resolve(__dirname,'../web/dist'),
      DB_DRIVER:'sqlite', DB_NAME:':memory:',AUTO_RESOLVE_TITLES:'false',SKIP_INITIAL_GEOLITE_DOWNLOAD:'true'}
  });
  let browser;
  try {
    for(let i=0;i<100;i++){
      if (server.exitCode !== null) throw Error('server exited');
      if(await fetch(origin+'/rest/health').then(r=>r.ok).catch(()=>false)) break;
      await wait(100);
    }
    const created = await fetch(origin+'/rest/v3/short-urls',{method:'POST',
      headers:{'X-Api-Key':secret,'Content-Type':'application/json'},
      body:JSON.stringify({shortCodeLength:5,customSlug:'demo',longUrl:'https://example.org',domain:'qr.example.org'})});
    assert.ok(created.ok, await created.text());
    browser=await chromium.launch();
    const page=await browser.newPage();
    page.setDefaultTimeout(5000);
    const errors=[];
    page.on('pageerror', e=>errors.push(e.message));
    await page.route('**/*',route=>route.request().url().startsWith(origin+'/') ? route.continue() : route.abort());
    await page.goto(origin+'/admin/');
    await page.locator('input[type=password]').fill(secret);
    await page.locator('button[type=submit]').first().click();
    await page.getByRole('button',{name:'Log out'}).waitFor();
    assert.equal(await page.evaluate(()=>JSON.stringify(localStorage).includes('shlink_rs_admin_profiles')),false);
    await page.getByRole('link',{name:'Short URLs',exact:true}).click();
    await page.route('**/demo/redirect-rules*',route=>route.fulfill({status:503,json:{detail:'Simulated read failure'}}));
    await page.getByTitle('Redirect Rules',{exact:true}).first().click();
    await page.getByText(/Simulated read failure/).waitFor();
    assert.ok(await page.getByRole('button',{name:'Save Redirect Rules'}).isDisabled());
    await page.getByRole('button',{name:'Cancel'}).click();
    await page.getByTitle('QR Code',{exact:true}).first().click();
    await page.locator('img[src*="qr.example.org/demo/qr-code"]').waitFor({state:'attached'});
    await page.keyboard.press('Escape');
    await page.getByRole('button',{name:'Log out'}).click();
    await page.locator('input[type=password]').waitFor();
    assert.equal(await page.getByText('Use Key').count(),0);
    assert.deepEqual(errors,[]);
    console.log('Admin browser test passed');
  } finally {
    server.kill('SIGTERM');
    await browser?.close();
  }
}
test().catch(error=>{console.error(error);process.exitCode=1});
