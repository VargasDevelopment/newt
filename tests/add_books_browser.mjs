import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {readdirSync, statSync, writeFileSync} from 'node:fs';
import http from 'node:http';
import {inflateSync} from 'node:zlib';

const EXPECTED_CSP = "default-src 'self'; img-src 'self' data:; frame-ancestors 'none'";

function decodePngPixels(png) {
  assert.equal(png.subarray(0, 8).toString('hex'), '89504e470d0a1a0a');
  let width = 0, height = 0, colorType = 0;
  const idats = [];
  for (let at = 8; at + 8 <= png.length; ) {
    const length = png.readUInt32BE(at);
    const kind = png.subarray(at + 4, at + 8).toString('ascii');
    const body = png.subarray(at + 8, at + 8 + length);
    if (kind === 'IHDR') {
      width = body.readUInt32BE(0);
      height = body.readUInt32BE(4);
      assert.equal(body[8], 8, 'Expected 8-bit PNG');
      colorType = body[9];
      assert(colorType === 2 || colorType === 6, `Unexpected PNG colorType ${colorType}`);
      assert.equal(body[12], 0, 'Expected non-interlaced PNG');
    } else if (kind === 'IDAT') idats.push(body);
    else if (kind === 'IEND') break;
    at += 12 + length;
  }
  const bpp = colorType === 6 ? 4 : 3;
  const stride = width * bpp;
  const inflated = inflateSync(Buffer.concat(idats));
  const raw = Buffer.alloc(height * stride);
  const paeth = (a, b, c) => {
    const p = a + b - c;
    const pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c);
    return pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
  };
  for (let y = 0; y < height; y++) {
    const filter = inflated[y * (stride + 1)];
    const src = y * (stride + 1) + 1;
    const dst = y * stride;
    for (let x = 0; x < stride; x++) {
      const byte = inflated[src + x];
      const left = x >= bpp ? raw[dst + x - bpp] : 0;
      const up = y > 0 ? raw[dst - stride + x] : 0;
      const upLeft = y > 0 && x >= bpp ? raw[dst - stride + x - bpp] : 0;
      raw[dst + x] = (byte + (filter === 0 ? 0 : filter === 1 ? left : filter === 2 ? up :
        filter === 3 ? ((left + up) >> 1) : paeth(left, up, upLeft))) & 255;
    }
  }
  return {width, height, bpp, raw};
}

const [chrome, directory, devicePort, mode] = process.argv.slice(2);
const location = '127.0.0.1:' + devicePort;
const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(fn, message) {
  for (let i = 0; i < 150; i++) {
    const result = await fn();
    if (result) return result;
    await wait(100);
  }
  throw Error(message);
}
let inject;
let receiptsOffline = false;
let receiptsUnsure = false;
const seenCsp = new Map();
const proxy = http.createServer((request, response) => {
  if (receiptsOffline && request.url.startsWith('/results/')) {
    response.destroy();
    return;
  }
  if (receiptsUnsure && request.url.startsWith('/results/')) {
    const payload = Buffer.from('{"result":"unsure","retry":true}');
    response.writeHead(200, {'content-type':'application/json','content-length':payload.length});
    response.end(payload);
    return;
  }
  const upload = /^\/books\/\d+$/.test(request.url);
  const fault = upload && inject;
  if (fault) inject = null;
  const headers = {...request.headers, host: location};
  if (headers.origin) headers.origin = 'http://' + location;
  const upstream = http.request({host:'127.0.0.1', port:devicePort, method:request.method, path:request.url, headers}, reply => {
    if (fault === 'reply' || fault === 'battery') {
      reply.resume();
      reply.on('end', () => response.destroy());
    } else if (fault === 'unsure') {
      // Simulate destination rename succeeding on Newt while read-back fails (Outcome::NotConfirmed).
      reply.resume();
      reply.on('end', () => {
        const payload = Buffer.from('{"result":"unsure","retry":true}');
        response.writeHead(200, {'content-type':'application/json','content-length':payload.length});
        response.end(payload);
      });
    } else {
      if (request.method === 'GET') seenCsp.set(request.url, reply.headers['content-security-policy']);
      response.writeHead(reply.statusCode, reply.headers);
      reply.pipe(response);
    }
  });
  upstream.on('error', () => response.destroy());
  response.on('close', () => { if (!response.writableEnded) upstream.destroy(); });
  if (fault === 'drop' || fault === 'reload' || fault === 'battery') {
    let passed = 0;
    request.on('data', chunk => {
      const piece = chunk.subarray(0, Math.max(0, 131072 - passed));
      if (piece.length) upstream.write(piece);
      passed += piece.length;
      if (passed >= 131072) {
        request.pause();
        if (fault === 'drop') setTimeout(() => response.destroy(), 300);
        if (fault === 'battery') writeFileSync(directory + '/add-books-gauge.txt', '10');
      }
    });
  } else request.pipe(upstream);
});
await new Promise(resolve => proxy.listen(0, '127.0.0.1', resolve));
const url = 'http://127.0.0.1:' + proxy.address().port;
const browser = spawn(chrome, ['--no-sandbox','--no-proxy-server','--remote-debugging-port=0',
  '--user-data-dir=' + directory + '/chrome-' + mode, 'about:blank'], {stdio:['ignore','ignore','pipe']});
try {
  let stderr = '';
  browser.stderr.on('data', data => { stderr += data; });
  const endpoint = await until(() => stderr.match(/DevTools listening on ws:\/\/127\.0\.0\.1:(\d+)/)?.[1], 'DevTools unavailable');
  const tabs = await fetch('http://127.0.0.1:' + endpoint + '/json/list').then(res => res.json());
  const wire = new WebSocket(tabs.find(tab => tab.type === 'page').webSocketDebuggerUrl);
  let number = 0;
  const callbacks = new Map();
  const events = [];
  const securityLogs = [];
  wire.addEventListener('message', message => {
    const data = JSON.parse(message.data);
    if (data.id) {
      const {resolve,reject} = callbacks.get(data.id);
      callbacks.delete(data.id);
      if (data.error) reject(Error(data.error.message));
      else resolve(data.result);
    } else {
      events.push(data);
      if (data.method === 'Log.entryAdded') {
        const entry = data.params?.entry;
        if (entry?.source === 'security' || /Content Security Policy/i.test(entry?.text || '')) {
          securityLogs.push(entry);
        }
      }
    }
  });
  await new Promise((resolve, reject) => { wire.onopen = resolve; wire.onerror = reject; });
  function call(method, params = {}) {
    return new Promise((resolve, reject) => {
      const id = ++number;
      callbacks.set(id, {resolve,reject});
      wire.send(JSON.stringify({id,method,params}));
    });
  }
  async function js(expression) {
    const value = await call('Runtime.evaluate', {expression, returnByValue:true, awaitPromise:true});
    if (value.exceptionDetails) throw Error(value.exceptionDetails.text);
    return value.result.value;
  }
  const root = directory + '/samples/';
  await call('Page.enable');
  await call('DOM.enable');
  await call('Log.enable');
  await call('Page.addScriptToEvaluateOnNewDocument', {
    source: `window.__cspViolations = [];
      document.addEventListener('securitypolicyviolation', event => {
        window.__cspViolations.push({
          directive: event.effectiveDirective || event.violatedDirective,
          blockedURI: event.blockedURI,
        });
      });`
  });
  await call('Page.setInterceptFileChooserDialog', {enabled:true});
  if (mode === 'mobile') {
    await call('Emulation.setDeviceMetricsOverride',{width:360,height:740,deviceScaleFactor:2,mobile:true});
    await call('Emulation.setTouchEmulationEnabled',{enabled:true,maxTouchPoints:1});
  }
  await call('Page.navigate', {url});
  await until(() => js('typeof send === "function"'), 'Page did not load');
  await js('new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))');
  // Device and browser-test transports must serve the exact same CSP, and the
  // embedded SVG wordmark (.mark) must render under that policy with 0 violations.
  for (const path of ['/', '/style.css', '/books.js']) {
    assert.equal(seenCsp.get(path), EXPECTED_CSP, `Unexpected CSP on ${path}`);
  }
  assert.deepEqual(await js('window.__cspViolations'), [], 'CSP violation on page load');
  assert.deepEqual(securityLogs, [], 'Browser logged a security/CSP error on page load');
  const markRect = await js('(() => { const r = document.querySelector(".mark").getBoundingClientRect(); return {x: r.x, y: r.y, width: r.width, height: r.height}; })()');
  assert(markRect.width > 40 && markRect.height > 10, `Unexpected .mark rect: ${JSON.stringify(markRect)}`);
  const {data: markPng} = await call('Page.captureScreenshot', {
    format: 'png',
    clip: {x: markRect.x, y: markRect.y, width: markRect.width, height: markRect.height, scale: 1},
  });
  const markPixels = decodePngPixels(Buffer.from(markPng, 'base64'));
  let inkPixels = 0, irisPixels = 0;
  for (let i = 0; i < markPixels.raw.length; i += markPixels.bpp) {
    const r = markPixels.raw[i], g = markPixels.raw[i + 1], b = markPixels.raw[i + 2];
    if (r < 90 && g < 90 && b < 90) inkPixels++;
    if (b > r + 15 && b > g + 30) irisPixels++;
  }
  assert(inkPixels > 50 && irisPixels > 5,
    `Newt wordmark (.mark) did not render under CSP (ink=${inkPixels}, iris=${irisPixels})`);
  assert(await js('document.documentElement.scrollWidth <= innerWidth'));
  const switchNote = "To switch devices, disconnect this one from Newt's Wi-Fi.";
  const bodyText = await js('document.body.innerText');
  assert(bodyText.includes(switchNote), `Missing one-device switch note on page: ${bodyText}`);
  async function click(selector) {
    const {x,y} = await js(`(() => { const node = document.querySelector(${JSON.stringify(selector)}); node.scrollIntoView(); const r = node.getBoundingClientRect(); return {x:r.x+r.width/2,y:r.y+r.height/2}; })()`);
    if (mode === 'mobile') {
      await call('Input.dispatchTouchEvent',{type:'touchStart',touchPoints:[{x,y}]});
      await call('Input.dispatchTouchEvent',{type:'touchEnd',touchPoints:[]});
    } else {
      await call('Input.dispatchMouseEvent',{type:'mousePressed',button:'left',clickCount:1,x,y});
      await call('Input.dispatchMouseEvent',{type:'mouseReleased',button:'left',clickCount:1,x,y});
    }
  }
  async function pick(...files) {
    events.length = 0;
    await click('label.pick');
    const event = await until(() => events.find(entry => entry.method === 'Page.fileChooserOpened'), 'File picker did not open');
    await call('DOM.setFileInputFiles',{backendNodeId:event.params.backendNodeId,files:files.map(file=>root+file)});
    await until(() => js('!busy'), 'Selection did not settle');
  }
  const rows = () => js('[...document.querySelectorAll("#list li")].map(x=>x.querySelector(".s").textContent)');
  const ready = async () => (await rows()).filter(text => text === 'Ready to send').length;
  async function send() {
    await click('#send');
    await until(() => js('!busy'), 'Send did not finish');
  }
  await pick('one/sample-1.epub');
  // Secondary "Choose books" button must keep high contrast after first pick
  // (including under sticky touch hover on mobile and pointer hover on desktop).
  if (mode === 'desktop') {
    const {x,y} = await js('(() => { const r = document.querySelector(".pick").getBoundingClientRect(); return {x:r.x+r.width/2,y:r.y+r.height/2}; })()');
    await call('Input.dispatchMouseEvent', {type:'mouseMoved', x, y});
  }
  const pickColors = await js('(() => { const s = getComputedStyle(document.querySelector(".pick")); return {color: s.color, bg: s.backgroundColor}; })()');
  assert.equal(pickColors.color, 'rgb(41, 43, 37)');
  assert.notEqual(pickColors.bg, 'rgb(25, 29, 23)', 'Choose books must not render dark-on-dark after pick');
  assert.notEqual(pickColors.bg, 'rgb(41, 43, 37)', 'Choose books must not render dark-on-dark after pick');
  await pick('two/sample-2.epub', 'two/sample-3.epub');
  await pick('one/sample-1.epub');
  assert.equal(await ready(),3);
  await click('li:nth-child(2) .remove');
  assert.equal(await ready(),2);
  await pick('one/sample-invalid.epub', 'one/sample-large.epub');
  assert.equal(await ready(),4);
  await send();
  assert.equal((await rows()).filter(x => x === 'Added').length,3);
  assert((await rows()).includes("Newt can't open this EPUB."));
  assert(await js('document.querySelector("#send").hidden'));
  await pick('one/sample-1.epub');
  await send();
  assert((await rows()).includes('Already on your Newt'));
  if (mode === 'desktop') {
    const {x,y} = await js('(() => { drop.scrollIntoView(); const r = drop.getBoundingClientRect(); return {x:r.x+5,y:r.y+5}; })()');
    for (const type of ['dragEnter','dragOver','drop']) {
      await call('Input.dispatchDragEvent', {type,x,y,data:{items:[],dragOperationsMask:1,files:[root+'two/sample-drop.epub']}});
    }
    await until(async () => await ready() === 1, 'Drop was not queued');
    await send();
  }
  const stageFiles = () => readdirSync(directory+'/card/Newt/Incoming').filter(n => /^NEWT[A-Z0-9]{4}\.NXS$/i.test(n));
  assert.deepEqual(stageFiles(), ['NEWTKEEP.NXS'], 'Startup sweep must keep the nonempty stage');
  assert(readdirSync(directory+'/card/Newt/Incoming').includes('keep-me.txt'), 'Startup sweep must keep foreign files');
  await pick('two/sample-retry.epub');
  inject = 'drop';
  await send();
  assert((await rows()).includes('Send interrupted. You can retry.'));
  assert.deepEqual(stageFiles(), ['NEWTKEEP.NXS']);
  await send();
  assert.equal((await rows()).filter(x=>x==='Send interrupted. You can retry.').length,0);
  await pick('two/sample-receipt.epub');
  const injectAdmission = fault => writeFileSync(directory + '/add-books-admission.txt', fault);
  const retryVisible = () => js('!document.querySelector("#send").hidden && document.querySelector("#send").textContent === "Retry"');
  injectAdmission('timeout');
  await send();
  assert.equal((await rows()).at(-1), 'Send interrupted. You can retry.');
  assert(await retryVisible());
  assert.deepEqual(stageFiles(), ['NEWTKEEP.NXS']);
  assert(!readdirSync(directory+'/card/Newt/Books').includes('sample-receipt.epub'));
  injectAdmission('fault');
  await send();
  assert.equal((await rows()).at(-1), "Couldn't confirm. You can retry.");
  assert(await retryVisible());
  assert.deepEqual(stageFiles(), ['NEWTKEEP.NXS']);
  // The same CC0 file now has a fresh check budget. Also exercise lost receipt recovery.
  inject = 'reply';
  receiptsOffline = true;
  await send();
  assert((await js('document.querySelector("#note").textContent')).includes("Couldn't check the send"));
  receiptsOffline = false;
  await send();
  assert.equal((await rows()).at(-1),'Added');
  await pick('two/sample-reload.epub');
  inject = 'reload';
  await click('#send');
  const staging = directory+'/card/Newt/Incoming';
  await until(() => readdirSync(staging).some(name => {
    try { return /^NEWT[A-Z0-9]{4}\.NXS$/i.test(name) && statSync(staging+'/'+name).size > 65536; } catch { return false; }
  }), 'No partial staged file before reload');
  await call('Page.reload');
  await until(() => js('document.querySelector("#note")?.textContent.includes("Choose your books again")'), 'Reload did not reconcile');
  assert.deepEqual(stageFiles(), ['NEWTKEEP.NXS']);
  await pick('two/sample-reload.epub');
  await send();
  assert.deepEqual(await rows(),['Added']);
  await pick('two/sample-after.epub');
  inject = 'unsure';
  await send();
  const unsureRow = (await rows()).at(-1);
  assert.equal(unsureRow, "Couldn't confirm. You can retry.");
  assert(!/^(Added|Not added)/.test(unsureRow));
  assert((await js('document.querySelector("#note").textContent')).includes('unconfirmed'));
  assert.equal(await js('document.querySelector("#send").textContent'), 'Retry');
  // Reload reconciliation of an unconfirmed outcome must also surface unconfirmed wording.
  receiptsUnsure = true;
  await call('Page.reload');
  await until(() => js('document.querySelector("#note")?.textContent.includes("Choose your books again")'), 'Reload unsure did not reconcile');
  const reloadUnsureNote = await js('document.querySelector("#note").textContent');
  assert(reloadUnsureNote.includes("Couldn't confirm"), reloadUnsureNote);
  assert(!reloadUnsureNote.includes('Not added'), reloadUnsureNote);
  receiptsUnsure = false;
  // Re-sending the already-landed book confirms it via SHA-256 as "Already on your Newt".
  await pick('two/sample-after.epub');
  await send();
  assert.deepEqual(await rows(),['Already on your Newt']);
  assert.deepEqual(stageFiles(), ['NEWTKEEP.NXS']);
  await pick('two/sample-battery.epub');
  inject = 'battery';
  await send();
  assert((await js('document.querySelector("#note").textContent')).includes('Battery is low.'));
  assert.deepEqual(stageFiles(), ['NEWTKEEP.NXS']);
  assert(readdirSync(staging).includes('keep-me.txt'));
  assert.deepEqual(await js('window.__cspViolations'), [], 'CSP violation during journey');
  assert.deepEqual(securityLogs, [], 'Browser logged a security/CSP error during journey');
  wire.close();
  console.log(`PASS ${mode}: picker, accumulate, remove, duplicate, multi-send, 21 MiB, bad EPUB, disconnect, lost receipt, reload, retry, later send and battery cut`);
} finally {
  browser.kill('SIGTERM');
  proxy.closeAllConnections();
  proxy.close();
}
