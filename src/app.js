'use strict';
const $ = (s, root = document) => root.querySelector(s);
const make = (tag, props = {}, ...children) => {
  const e = Object.assign(document.createElement(tag), props);
  e.append(...children);
  return e;
};
const size = n => {
  const [v, unit] = n < 1024 ? [n, 'B'] : n < 1048576 ? [n / 1024, 'KB'] : [n / 1048576, 'MB'];
  return (unit === 'B' ? v : v.toFixed(1).replace(/\.0$/, '')) + ' ' + unit;
};

/* ---- After logging out ---- */
// Browsers can restore a page from memory on Back, even after logout. Keep it
// hidden until the server confirms that it may still be shown.
addEventListener('pageshow', async e => {
  if (!e.persisted || !('loggedIn' in document.body.dataset)) return;
  document.body.hidden = true;
  const reply = await fetch(location.href, { method: 'HEAD', redirect: 'manual' }).catch(() => null);
  if (reply?.status === 200) document.body.hidden = false; else location.reload();
});

/* ---- Dialogs ---- */
// `ok` is a button or link; Cancel has focus and Escape closes.
function ask(title, detail, ok) {
  const cancel = make('button', { type: 'button', className: 'btn', autofocus: true, textContent: 'Cancel' });
  const heading = make('h2', { id: 'dialog-title', textContent: title });
  const row = make('div', { className: 'row' }, cancel, ok);
  const d = make('dialog', {}, heading, detail, row);
  d.setAttribute('aria-labelledby', 'dialog-title');
  cancel.addEventListener('click', () => d.close());
  ok.addEventListener('click', () => d.close());
  d.addEventListener('close', () => d.remove());
  document.body.append(d);
  d.showModal();
}

function confirmLink(e) {
  const a = e.target.closest?.('.text a');
  if (!a || (e.type === 'auxclick' && e.button !== 1)) return;
  e.preventDefault();
  // The parsed address shows what really opens: punycode, and `user@` tricks
  const u = new URL(a.href);
  const login = u.username || u.password ? u.username + (u.password ? ':' + u.password : '') + '@' : '';
  const before = u.protocol + '//' + login;
  const detail = make('p', { className: 'addr' }, before, make('b', { textContent: u.host }), u.href.slice(before.length + u.host.length));
  ask('Open this link?', detail, make('a', { className: 'btn main', href: u.href, target: '_blank', rel: 'noopener noreferrer', textContent: 'Open link' }));
}
document.addEventListener('click', confirmLink);
document.addEventListener('auxclick', confirmLink);

for (const form of document.querySelectorAll('form[data-confirm]')) {
  form.addEventListener('submit', e => {
    e.preventDefault();
    const ok = make('button', { type: 'button', className: 'btn main', textContent: form.dataset.ok });
    ok.addEventListener('click', () => form.submit());
    ask(form.dataset.confirm, make('p', { className: 'hint', textContent: form.dataset.detail }), ok);
  });
}

/* ---- Copying ---- */
const status = $('#status');
function report(button, text) {
  button.dataset.label ??= button.textContent;
  button.textContent = text;
  if (status) status.textContent = text;
  clearTimeout(button.timer);
  button.timer = setTimeout(() => { button.textContent = button.dataset.label; }, 2000);
}
async function copyText(text) {
  if (navigator.clipboard && isSecureContext) return navigator.clipboard.writeText(text);
  const ta = make('textarea', { value: text, className: 'sr' });
  document.body.append(ta);
  ta.select();
  const ok = document.execCommand('copy');
  ta.remove();
  if (!ok) throw new Error('copy failed');
}
// Clipboards take PNG only. The blob is passed as a promise because Safari
// insists that write() is called directly from the click.
function copyImage() {
  const png = (async () => {
    const img = $('.full img');
    await img.decode();
    const c = make('canvas', { width: img.naturalWidth, height: img.naturalHeight });
    c.getContext('2d').drawImage(img, 0, 0);
    return new Promise((ok, no) => c.toBlob(b => b ? ok(b) : no(new Error('encode failed')), 'image/png'));
  })();
  return navigator.clipboard.write([new ClipboardItem({ 'image/png': png })]);
}
const pasteText = () => {
  const lines = document.querySelectorAll('.lt');
  return lines.length ? [...lines].map(l => l.textContent).join('\n') : $('.text').textContent;
};
const copiers = { link: () => copyText(location.origin + location.pathname), text: () => copyText(pasteText()), image: copyImage };
for (const b of document.querySelectorAll('[data-copy]')) {
  if (b.dataset.copy === 'image' && !(window.ClipboardItem && navigator.clipboard?.write)) { b.remove(); continue; }
  b.addEventListener('click', async () => {
    try { await copiers[b.dataset.copy](); report(b, 'Copied'); } catch { report(b, 'Couldn’t copy'); }
  });
}
$('.lines')?.addEventListener('click', async e => {
  const b = e.target.closest('.ln');
  if (!b) return;
  try { await copyText(b.nextElementSibling.textContent); } catch { return; }
  b.parentElement.classList.add('copied');
  setTimeout(() => b.parentElement.classList.remove('copied'), 1200);
});

/* ---- New paste ---- */
const form = $('#new');
if (form) {
  const { maxImage, maxText, accept } = form.dataset;
  const text = $('#content'), input = $('#image'), box = $('#box'), title = $('#new-label'), kept = $('#kept');
  const attach = $('.attach'), who = $('.who'), submit = $('#submit'), expiry = $('#ttl'), custom = $('#ttl-custom');
  let image = null, xhr = null, url = null;
  form.noValidate = true;

  // One list, with the minutes field behind "Custom…"
  expiry.append(make('option', { value: '', textContent: 'Custom…' }));
  if (custom.value) expiry.value = '';
  const showCustom = () => { custom.parentElement.hidden = expiry.value !== ''; };
  expiry.addEventListener('change', () => {
    showCustom();
    if (expiry.value) custom.value = ''; else custom.focus();
  });
  showCustom();

  function clearError() {
    $('#alert')?.remove();
    $('#who-msg')?.remove();
    box.classList.remove('bad');
    who.classList.remove('bad');
    who.removeAttribute('aria-describedby');
  }
  function fail(message, needsLogin) {
    clearError();
    const p = make('p', { id: 'alert', className: 'alert', tabIndex: -1 }, message);
    p.setAttribute('role', 'alert');
    if (needsLogin) p.append(' ', make('a', { href: form.dataset.login, target: '_blank', textContent: 'Log in in a new tab' }), ', then try again.');
    form.prepend(p);
    p.scrollIntoView({ block: 'nearest' });
  }

  const card = make('div', { hidden: true });
  box.append(card);
  function draw() {
    const on = !!image;
    text.hidden = on;
    attach.hidden = on;
    card.hidden = !on;
    title.textContent = on ? 'New image paste' : 'New paste';
    submit.textContent = on ? 'Upload image' : 'Create paste';
    kept.hidden = !(on && text.value.trim());
    if (url) URL.revokeObjectURL(url);
    url = null;
    if (!on) { card.replaceChildren(); return; }
    url = URL.createObjectURL(image);
    const remove = make('button', { type: 'button', className: 'btn quiet', textContent: 'Remove' });
    remove.addEventListener('click', () => { image = null; clearError(); draw(); text.focus(); });
    const replace = make('button', { type: 'button', className: 'btn', textContent: 'Replace' });
    replace.addEventListener('click', () => input.click());
    card.replaceChildren(
      make('div', { className: 'shot' }, make('img', { src: url, alt: 'Preview of ' + image.name })),
      make('div', { className: 'info' },
        make('div', { className: 'name' }, make('b', { textContent: image.name }), make('span', { className: 'hint', textContent: size(image.size) })),
        replace, remove));
  }
  function choose(file) {
    if (!file || xhr) return;
    input.value = '';
    if (!accept.split(',').includes(file.type)) {
      fail(`${file.name} can’t be used. Choose a PNG, JPEG, GIF or WebP image.`);
      return;
    }
    if (file.size > +maxImage) {
      fail(`${file.name} is too large. It is ${size(file.size)} and the limit is ${size(+maxImage)}. Choose a smaller image.`);
      box.classList.add('bad');
      return;
    }
    clearError();
    image = file;
    draw();
  }

  input.addEventListener('change', () => choose(input.files[0]));
  // Anywhere on the page, so a missed drop doesn't navigate away from the form
  const hasFiles = e => [...(e.dataTransfer?.types || [])].includes('Files');
  document.addEventListener('dragover', e => { if (hasFiles(e)) { e.preventDefault(); box.classList.add('drag'); } });
  document.addEventListener('dragleave', e => { if (!e.relatedTarget) box.classList.remove('drag'); });
  document.addEventListener('drop', e => {
    if (!hasFiles(e)) return;
    e.preventDefault();
    box.classList.remove('drag');
    choose(e.dataTransfer.files[0]);
  });
  // Spreadsheets put a picture next to the text; the text is what was meant
  document.addEventListener('paste', e => {
    const file = [...(e.clipboardData?.files || [])].find(f => f.type.startsWith('image/'));
    if (!file || e.clipboardData.getData('text/plain')) return;
    e.preventDefault();
    choose(file);
  });

  function busy(on) {
    for (const el of form.querySelectorAll('input, select, textarea, .info button')) el.disabled = on;
    submit.classList.toggle('main', !on);
    if (on) submit.textContent = 'Cancel'; else draw();
  }

  form.addEventListener('submit', e => {
    e.preventDefault();
    if (xhr) { xhr.abort(); return; }
    clearError();
    if (!image && !text.value.trim()) { fail('Nothing to save yet. Type some text or add an image.'); text.focus(); return; }
    if (!image && new Blob([text.value]).size > +maxText) { fail(`This text is too long. The limit is ${size(+maxText)}.`); return; }
    if (!custom.parentElement.hidden && !(custom.checkValidity() && custom.value)) {
      fail(`Enter how many minutes to keep the paste, from 1 to ${custom.max}.`);
      custom.focus();
      return;
    }
    const choices = [...who.querySelectorAll('input[type=radio]')];
    if (choices.length && !choices.some(c => c.checked)) {
      who.classList.add('bad');
      const msg = make('p', { id: 'who-msg', className: 'msg', textContent: 'Choose public or private to continue.' });
      msg.setAttribute('role', 'alert');
      who.append(msg);
      who.setAttribute('aria-describedby', 'who-msg');
      choices[0].focus();
      return;
    }
    const data = new FormData();
    for (const [k, v] of new FormData(form)) if (k !== 'image' && k !== 'content') data.append(k, v);
    if (image) data.append('image', image); else data.append('content', text.value);
    send(data);
  });

  function send(data) {
    xhr = new XMLHttpRequest();
    busy(true);
    const percent = make('span', { textContent: '0%' });
    const bar = make('progress', { max: 100, value: 0 });
    bar.setAttribute('aria-label', 'Upload progress');
    const label = make('span', { textContent: image ? 'Uploading ' + image.name : 'Saving' });
    const up = make('div', { className: 'up' }, make('div', {}, label, percent), bar);
    box.append(up);
    xhr.upload.addEventListener('progress', e => {
      if (!e.lengthComputable) return;
      bar.value = Math.floor(e.loaded / e.total * 100);
      percent.textContent = bar.value + '%';
      if (bar.value === 100) label.textContent = 'Finishing';
    });
    const done = () => { up.remove(); xhr = null; busy(false); };
    xhr.addEventListener('abort', done);
    xhr.addEventListener('error', () => { done(); fail('The upload didn’t go through. Check your connection and try again.'); });
    xhr.addEventListener('load', () => {
      const { status: code, responseText: body } = xhr;
      const ours = (xhr.getResponseHeader('Content-Type') || '').startsWith('text/plain') && body.length < 300;
      if (code === 201 && ours) { location.assign(body); return; }
      done();
      if (ours && code === 400 || ours && code >= 401 && code < 500 || ours && code === 507) fail(body, code === 401);
      else if (code === 413) fail('That is too large for the server to accept.');
      else fail(`The server couldn’t save this (error ${code}). Try again in a moment.`);
    });
    xhr.open('POST', form.action);
    xhr.setRequestHeader('Accept', 'text/plain');
    xhr.send(data);
  }

  // Coming back with the browser's Back button after a successful paste
  addEventListener('pageshow', e => {
    if (!e.persisted) return;
    $('.up')?.remove();
    xhr = null;
    image = null;
    busy(false);
  });
}
