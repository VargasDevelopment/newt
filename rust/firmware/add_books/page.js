// Newt's page: names and sizes first, then one book at a time. Status words match the X3.
const $ = id => document.getElementById(id);
const token = document.querySelector('meta[name=newt-session]').content;
const W = {wait:'Waiting', check:'Checking', added:'Added', same:'Already on your Newt', unsure:'Not confirmed. Check Books on your X3.'};
let books = [];
const say = (text, bad) => { $('note').textContent = text; $('note').className = bad ? 'bad' : ''; };
const size = n => n < 1e6 ? Math.max(1, Math.round(n / 1e3)) + ' KB' : (n / 1e6).toFixed(1) + ' MB';
function draw() {
  $('list').replaceChildren(...books.map(b => {
    const li = document.createElement('li'), n = document.createElement('span'), z = document.createElement('span'), s = document.createElement('span');
    n.className = 'n'; n.textContent = b.file.name;  // names are text, never markup
    z.className = 'size'; z.textContent = size(b.file.size);
    s.className = 's'; s.textContent = b.text;
    li.append(n, z, s);
    li.className = b.kind || '';
    if (b.pct != null) { const p = document.createElement('progress'); p.max = 100; p.value = b.pct; li.append(p); }
    return li;
  }));
  const ready = books.filter(b => b.go && !b.final).length;
  $('send').hidden = !ready; $('send').textContent = ready > 1 ? `Send ${ready} books` : 'Send';
}
let post = (path, body, onProgress, headers = {}) => new Promise((ok, fail) => {
  const x = new XMLHttpRequest();
  x.open('POST', path); x.setRequestHeader('X-Newt-Session', token);
  for (const [name, value] of Object.entries(headers)) x.setRequestHeader(name, value);
  if (onProgress) x.upload.onprogress = e => e.lengthComputable && onProgress(Math.round(100 * e.loaded / e.total));
  x.onload = () => x.status === 200 ? ok(JSON.parse(x.responseText)) : fail(x.status);
  x.onerror = () => fail(0); x.send(body);
});
async function choose(files) {
  const send = $('send');
  if (send.disabled) return;
  send.disabled = true;
  say('');
  const fresh = [...files].map(file => ({file, text: W.wait, go: true}));
  books = books.filter(b => b.final).concat(fresh);
  draw();
  try {
    for (const book of fresh) {
      const attempt = await post('/books/names', book.file.name, null, {
        'X-Newt-Size': String(book.file.size)
      });
      if (attempt.id) book.id = attempt.id;
      else finish(book, attempt);
      if (attempt.stop) break;
    }
  } catch (code) {
    lost(code);
  } finally {
    for (const book of fresh) if (!book.id) book.go = false;
    send.disabled = false;
    draw();
  }
}
function finish(book, result) {
  Object.assign(book, {final: true, pct: null, kind: result.why ? 'bad' : result.result === 'added' ? 'ok' : '',
    text: result.why ? 'Not added: ' + result.why : W[result.result]});
  draw();
}
async function recover(book) {
  for (let i = 0; i < 4; i++) {
    await new Promise(resolve => setTimeout(resolve, 1500));
    try {
      const result = await post('/results/' + book.id, null);
      if (!result.pending) { finish(book, result); return true; }
    } catch (code) {
      if (code) return;
    }
  }
}
async function send() {
  $('send').disabled = true;
  const queue = books.filter(b => b.go && !b.final);
  for (const [index, book] of queue.entries()) {
    try {
      const result = await post('/books/' + book.id, book.file,
        pct => { book.text = pct < 100 ? `Sending ${pct}%` : W.check; book.pct = pct < 100 ? pct : null; draw(); },
        {'X-Newt-Position': `${index + 1}/${queue.length}`});
      finish(book, result);
      if (result.stop) break;
    } catch (code) {
      book.pct = null;
      book.text = 'Connection lost. Check Books on your X3.';
      book.final = true; book.kind = 'bad';
      draw();
      const found = !code && book.id && await recover(book);
      if (!found) lost(code);
      break;
    }
  }
  $('send').disabled = false;
  draw();
  if (!$('note').textContent) say('Finished. Send more, or press Done on your Newt.');
}
function lost(code) {
  say(code === 410 ? 'Your Newt ended this visit. Check Books on your X3.'
    : code === 403 ? 'This isn’t open on your Newt.'
    : 'Connection lost. Check Books on your X3 before sending again.', true);
}
$('f').onchange = e => { choose(e.target.files); e.target.value = ''; };
$('send').onclick = send;
const drop = $('drop');
drop.ondragover = e => { e.preventDefault(); drop.classList.add('over'); };
drop.ondragleave = () => drop.classList.remove('over');
drop.ondrop = e => { e.preventDefault(); drop.classList.remove('over'); choose(e.dataTransfer.files); };
