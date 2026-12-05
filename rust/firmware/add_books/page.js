// Files stay in the browser until Send. Newt receives one book at a time.
const $ = id => document.getElementById(id);
const token = document.querySelector('meta[name=newt-session]').content;
const books = [];
let busy = false;
let stopped = false;
const labels = {added: 'Added', same: 'Already on your Newt',
  interrupted: 'Send interrupted. You can retry.',
  unsure: "Couldn't confirm. You can retry."};
const size = n => n < 1e6 ? Math.max(1, Math.round(n / 1e3)) + ' KB' : (n / 1e6).toFixed(1) + ' MB';

function say(text, bad = false) {
  $('note').textContent = text;
  $('note').className = bad ? 'bad' : '';
}

function draw() {
  const ready = books.filter(book => !book.done).length;
  $('f').disabled = busy || stopped;
  $('send').hidden = !ready || stopped;
  $('send').disabled = busy;
  $('send').textContent = ready > 1 ? `Send ${ready} books` : books.some(book => !book.done && book.bad) ? 'Retry' : 'Send';
  $('list').replaceChildren(...books.map(book => {
    const row = document.createElement('li');
    row.className = book.bad ? 'bad' : book.done ? 'ok' : '';
    for (const [className, text] of [['n', book.file.name], ['size', size(book.file.size)], ['s', book.text]]) {
      const span = document.createElement('span');
      span.className = className;
      span.textContent = text;
      row.append(span);
    }
    if (book.pct != null) {
      const progress = document.createElement('progress');
      progress.max = 100;
      progress.value = book.pct;
      progress.setAttribute('aria-label', 'Book upload');
      row.append(progress);
    }
    if (!book.done) {
      const remove = document.createElement('button');
      remove.type = 'button';
      remove.className = 'remove';
      remove.textContent = 'Remove';
      remove.setAttribute('aria-label', 'Remove ' + book.file.name);
      remove.disabled = busy;
      remove.onclick = () => {
        const index = books.indexOf(book);
        books.splice(index, 1);
        draw();
        ($('list').querySelectorAll('.remove')[index] || $('f')).focus();
      };
      row.append(remove);
    }
    return row;
  }));
}

async function sameFile(left, right) {
  if (left.name !== right.name || left.size !== right.size) return false;
  if (left === right) return true;
  // Equal names and sizes aren't enough across folders. Compare bounded slices.
  const chunk = 256 * 1024;
  for (let at = 0; at < left.size; at += chunk) {
    const [a, b] = await Promise.all([left, right].map(file => file.slice(at, at + chunk).arrayBuffer()));
    const x = new Uint8Array(a), y = new Uint8Array(b);
    if (x.some((byte, i) => byte !== y[i])) return false;
  }
  return true;
}

async function choose(files) {
  if (busy || stopped || !files.length) return;
  busy = true;
  say('');
  draw();
  try {
    for (const file of files) {
      let duplicate = false;
      for (const book of books) {
        if (!book.done && await sameFile(book.file, file)) { duplicate = true; break; }
      }
      if (!duplicate) books.push({file, text: 'Ready to send'});
    }
  } catch {
    say("Couldn't read a selected file. Choose it again.", true);
  } finally {
    busy = false;
    draw();
  }
}

function post(path, body, {headers = {}, progress, timeout = 15000} = {}) {
  return new Promise((resolve, reject) => {
    const request = new XMLHttpRequest();
    request.open('POST', path);
    request.timeout = timeout;
    request.setRequestHeader('X-Newt-Session', token);
    for (const [name, value] of Object.entries(headers)) request.setRequestHeader(name, value);
    if (progress) request.upload.onprogress = event => {
      if (event.lengthComputable) progress(Math.round(100 * event.loaded / event.total));
    };
    request.onload = () => {
      if (request.status !== 200) return reject(request.status);
      try { resolve(JSON.parse(request.responseText)); } catch { reject(0); }
    };
    request.onerror = request.ontimeout = request.onabort = () => reject(0);
    request.send(body);
  });
}

function resultText(result) {
  return result.why || labels[result.result];
}

function apply(book, result) {
  const text = resultText(result);
  const success = result.result === 'added' || result.result === 'same';
  Object.assign(book, {text, pct: null, bad: !success, done: !result.retry});
  if (result.stop) {
    stopped = true;
    say(text, true);
  }
  draw();
}

function receipt(id) {
  try {
    const key = 'newt-last-send';
    if (id !== undefined) sessionStorage.setItem(key, token + ':' + id);
    else {
      const saved = sessionStorage.getItem(key);
      if (saved?.startsWith(token + ':')) return saved.slice(token.length + 1);
    }
  } catch {
    // Re-selecting the same file still checks its contents on Newt.
  }
}

async function check(id) {
  for (let tries = 0; tries < 3; tries++) {
    try {
      const result = await post('/results/' + id, null, {timeout: 4000});
      // Newt serves requests in order. A pending receipt means this upload
      // never reached the transfer handler.
      return result.pending ? {result: 'interrupted', retry: true} : result;
    } catch (status) {
      if (status) break;
    }
  }
}

function disconnected(status) {
  if (status === 403 || status === 410) {
    stopped = true;
    return 'This visit ended. Start Add books on your Newt and open the new page.';
  }
  return "Couldn't reach your Newt. Reconnect to its Wi-Fi and try again.";
}

async function send() {
  if (busy || stopped) return;
  busy = true;
  say('');
  const queue = books.filter(book => !book.done);
  draw();
  try {
    for (const [index, book] of queue.entries()) {
      let id = book.attempt;
      book.text = 'Checking';
      draw();
      try {
        if (id) {
          const previous = await check(id);
          if (!previous) throw 0;
          book.attempt = null;
          if (!previous.retry) {
            apply(book, previous);
            if (stopped) break;
            continue;
          }
        }
        id = null;
        const preflight = await post('/books/names', book.file.name, {
          headers: {'X-Newt-Size': String(book.file.size)}
        });
        id = preflight.id;
        if (!id) {
          apply(book, preflight);
        } else {
          book.attempt = id;
          receipt(id);
          const result = await post('/books/' + id, book.file, {
            headers: {'X-Newt-Position': `${index + 1}/${queue.length}`}, timeout: 600000,
            progress: pct => {
              book.pct = pct < 100 ? pct : null;
              book.text = pct < 100 ? `Sending ${pct}%` : 'Checking';
              draw();
            }
          });
          book.attempt = null;
          apply(book, result);
        }
      } catch (status) {
        book.pct = null;
        book.text = id ? 'Checking whether it arrived…' : disconnected(status);
        draw();
        const result = id && await check(id);
        if (result) {
          book.attempt = null;
          apply(book, result);
        } else {
          book.bad = true;
          book.text = disconnected(status);
          say(id && !stopped ? "Couldn't check the send. Reconnect to your Newt and retry this book." : book.text, true);
          break;
        }
      }
      if (stopped) break;
    }
    if (!$('note').textContent) {
      if (books.some(book => !book.done)) say('Retry any unfinished or unconfirmed send, or choose more books.', true);
      else say('Choose more books, or press Done on your Newt.');
    }
  } finally {
    busy = false;
    draw();
  }
}

$('f').onchange = event => {
  const files = [...event.target.files];
  event.target.value = '';
  choose(files);
};
$('send').onclick = send;
const drop = $('drop');
drop.ondragover = event => { event.preventDefault(); if (!busy && !stopped) drop.classList.add('over'); };
drop.ondragleave = () => drop.classList.remove('over');
drop.ondrop = event => {
  event.preventDefault();
  drop.classList.remove('over');
  choose([...event.dataTransfer.files]);
};

const previous = receipt();
if (previous) {
  say('Checking the previous send…');
  check(previous).then(result => {
    if (books.length || busy) return;
    const resume = 'Choose your books again to continue.';
    const unsure = result?.result === 'unsure';
    say(result?.result === 'added' || result?.result === 'same'
      ? resultText(result) + '. ' + resume
      : unsure ? resultText(result) + ' ' + resume
      : result?.stop ? resultText(result) : resume, Boolean(result?.stop || unsure));
    if (result?.stop) { stopped = true; draw(); }
  });
}
