'use strict';
const $ = id => document.getElementById(id);
const POLL_MS = 3000;
const SPIN_MS = 6000;
const COLORS = [['#d8452e', '#fff'], ['#f2b134', '#2b1020'], ['#1f7f7a', '#fff'], ['#fbf1dc', '#2b1020']];

let state = null;
let seenSpin = null;   // id of the last spin shown; null until the first load
let animating = false;
let password = sessionStorage.getItem('admin') || '';

// ---- helpers ----
function el(tag, props = {}, ...kids) {
  const e = Object.assign(document.createElement(tag), props);
  e.append(...kids.filter(k => k != null));
  return e;
}
function poster(url) {
  if (!url) return el('div', { className: 'poster' });
  return el('img', { className: 'poster', src: url, alt: '', loading: 'lazy' });
}
let toastTimer;
function toast(msg) {
  $('toast').textContent = msg;
  $('toast').hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { $('toast').hidden = true; }, 4500);
}
async function api(path, body, headers = {}) {
  let res;
  try {
    res = await fetch('api/' + path, body && {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', ...headers },
      body: JSON.stringify(body),
    });
  } catch {
    throw new Error("Can't reach the server.");
  }
  if (res.status === 204) return null;
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw Object.assign(new Error(data.error || 'Something went wrong.'), { status: res.status });
  return data;
}
// Runs a button's action with the button disabled, and shows any error.
async function act(button, fn) {
  button.disabled = true;
  try { await fn(); } catch (e) { toast(e.message); } finally { button.disabled = false; }
  syncSpinButton();
}

// ---- wheel ----
let drawn = '';
function drawWheel(titles) {
  const canvas = $('wheel');
  const size = Math.round(canvas.clientWidth * Math.min(devicePixelRatio || 1, 2));
  const key = size + JSON.stringify(titles);
  if (!size || key === drawn) return;
  drawn = key;
  canvas.width = canvas.height = size;
  canvas.style.transition = 'none';
  canvas.style.transform = 'none';
  const c = canvas.getContext('2d');
  const r = size / 2, n = titles.length, step = 2 * Math.PI / (n || 1);
  c.translate(r, r);
  if (!n) {
    c.beginPath(); c.arc(0, 0, r - 2, 0, 7); c.fillStyle = '#3a1a2c'; c.fill();
    return;
  }
  const font = Math.max(size * 0.014, Math.min(size * 0.034, r * step * 0.5));
  c.font = `600 ${font}px system-ui, sans-serif`;
  c.textAlign = 'right';
  c.textBaseline = 'middle';
  const room = r * 0.66;
  titles.forEach((title, i) => {
    // The last segment touches the first, so it must not share its colour.
    const color = COLORS[n > 1 && i === n - 1 && i % 4 === 0 ? 2 : i % 4];
    c.beginPath(); c.moveTo(0, 0); c.arc(0, 0, r - 2, i * step, (i + 1) * step);
    c.fillStyle = color[0]; c.fill();
    let text = title;
    while (text.length > 1 && c.measureText(text).width > room) text = text.slice(0, -2).trimEnd() + '…';
    c.save();
    c.rotate((i + 0.5) * step);
    c.fillStyle = color[1];
    c.fillText(text, r * 0.95, 0);
    c.restore();
  });
}
// The pointer sits at 3 o'clock, which is where segment 0 starts.
function angleFor(spin) {
  return -360 * (spin.winner + spin.offset) / spin.items.length;
}
async function playSpin(spin) {
  animating = true;
  syncSpinButton();
  $('result').hidden = true;
  drawn = '';
  drawWheel(spin.items);
  const canvas = $('wheel');
  const ms = matchMedia('(prefers-reduced-motion: reduce)').matches ? 0 : SPIN_MS;
  canvas.getBoundingClientRect(); // apply the reset before animating
  canvas.style.transition = `transform ${ms}ms cubic-bezier(.12,.75,.12,1)`;
  canvas.style.transform = `rotate(${360 * 7 + angleFor(spin)}deg)`;
  await new Promise(done => setTimeout(done, ms + 100));
  animating = false;
  render();
}
function syncSpinButton() {
  const ready = state && state.picks.some(p => p.available);
  $('spin').disabled = animating || !ready;
}
function renderResult(spin) {
  const box = $('result');
  box.hidden = !spin;
  if (!spin) return;
  const facts = [spin.year || null, spin.runtime ? `${spin.runtime} min` : null, spin.genres.slice(0, 3).join(', ') || null];
  const onWheel = state.picks.some(p => p.tmdb === spin.tmdb);
  const remove = el('button', { textContent: 'Take it off the wheel' });
  remove.onclick = () => act(remove, () => removePick(spin.tmdb));
  box.replaceChildren(poster(spin.poster), el('div', {},
    el('h3', { textContent: spin.title }),
    el('p', { textContent: facts.filter(Boolean).join(' · ') }),
    el('p', { className: 'plot', textContent: spin.overview }),
    onWheel ? remove : null));
}

// ---- wheel page ----
async function removePick(tmdb) { apply(await api('picks/remove', { tmdb })); }
function renderPicks() {
  const picks = state.picks;
  $('count').textContent = picks.length ? `(${picks.length})` : '';
  $('empty').hidden = picks.length > 0;
  $('picks').replaceChildren(...picks.map(p => {
    const b = el('button', { className: 'quiet', textContent: 'Remove', ariaLabel: `Remove ${p.title}` });
    b.onclick = () => act(b, () => removePick(p.tmdb));
    return el('li', { className: p.available ? '' : 'off' },
      el('span', {}, p.title + ' ', el('small', { textContent: p.available ? p.year || '' : 'not available, skipped' })), b);
  }));
}

let catalog = [], limit = 48, catalogCall = 0;
async function loadCatalog(refresh) {
  const call = ++catalogCall;
  const q = new URLSearchParams({ q: $('filter').value, limit });
  if (refresh) q.set('refresh', 1);
  try {
    const res = await api('movies?' + q);
    if (call !== catalogCall) return; // a newer search is under way
    catalog = res.items;
    $('more').hidden = res.total <= catalog.length || limit >= 480;
    $('catalog-note').textContent = res.warning ? `${res.warning} Showing the last known list.`
      : res.total ? '' : 'No movies match. You can request it on the other page.';
  } catch (e) {
    if (call !== catalogCall) return;
    catalog = [];
    $('more').hidden = true;
    $('catalog-note').textContent = e.message;
  }
  renderCatalog();
}
function renderCatalog() {
  const on = new Set(state ? state.picks.map(p => p.tmdb) : []);
  $('catalog').replaceChildren(...catalog.map(m => {
    const added = on.has(m.tmdb);
    const b = el('button', { textContent: !m.available ? 'Not available' : added ? 'Remove' : 'Add' });
    b.className = added || !m.available ? 'quiet' : '';
    b.ariaLabel = `${b.textContent}: ${m.title}`;
    b.disabled = !m.available && !added;
    b.onclick = () => act(b, async () => {
      if (added) await removePick(m.tmdb); else apply(await api('picks/add', { tmdb: m.tmdb }));
    });
    return el('div', { className: m.available ? 'card' : 'card off' }, poster(m.poster),
      el('b', { textContent: m.title }), el('small', { textContent: m.year || '' }), b);
  }));
}

// ---- request page ----
const STATUS = { pending: 'Waiting for approval', approved: 'Approved, on its way', declined: 'Declined', available: 'Available' };
let found = [];
function renderFound() {
  $('found').replaceChildren(...found.map(f => {
    const asked = state.requests.find(r => r.kind === f.kind && r.ext === f.ext);
    const label = asked ? STATUS[asked.status] : f.library ? 'Already in the library' : null;
    const b = el('button', { textContent: 'Request' });
    b.onclick = () => act(b, async () => {
      localStorage.setItem('name', $('name').value);
      apply(await api('requests/add', { kind: f.kind, ext: f.ext, by: $('name').value }));
      toast(`Requested ${f.title}.`);
    });
    return el('li', {}, poster(f.poster),
      el('div', {}, el('b', { textContent: f.title + ' ' }), el('small', { textContent: f.year || '' }), el('p', { textContent: f.overview || '' })),
      el('div', { className: 'act' }, label ? el('small', { textContent: label }) : b));
  }));
}
function renderRequests() {
  $('admin').hidden = !state.admin;
  $('admin').textContent = password ? 'Leave admin' : 'Admin';
  $('kind').hidden = !state.shows;
  $('requests-empty').hidden = state.requests.length > 0;
  $('requests').replaceChildren(...state.requests.slice().reverse().map(r => {
    const decide = (text, action, quiet) => {
      const b = el('button', { textContent: text, className: quiet ? 'quiet' : '' });
      b.onclick = () => act(b, async () => {
        try {
          apply(await api('requests/decide', { id: r.id, action }, { 'X-Admin-Password': password }));
        } catch (e) {
          if (e.status === 403) setPassword('');
          throw e;
        }
      });
      return b;
    };
    const buttons = !password ? [] : r.status === 'pending'
      ? [decide('Approve', 'approve'), decide('Decline', 'decline', true)] : [decide('Clear', 'remove', true)];
    const info = [r.kind === 'show' ? 'Show' : 'Movie', r.year || null, r.by ? `asked by ${r.by}` : null];
    return el('li', {}, poster(r.poster),
      el('div', {}, el('b', { textContent: r.title }), el('p', { textContent: info.filter(Boolean).join(' · ') })),
      el('div', { className: 'act' }, el('small', { textContent: STATUS[r.status] }), ...buttons));
  }));
}
function setPassword(p) {
  password = p;
  if (p) sessionStorage.setItem('admin', p); else sessionStorage.removeItem('admin');
  renderRequests();
}

// ---- state ----
function apply(next) {
  if (!next || (state && next.rev < state.rev)) return;
  state = next;
  const spin = state.spin;
  const fresh = spin && seenSpin !== null && spin.id !== seenSpin;
  seenSpin = spin ? spin.id : 0;
  if (fresh) playSpin(spin);
  render();
}
function render() {
  if (!state) return;
  renderPicks();
  renderCatalog();
  renderFound();
  renderRequests();
  if (!animating) {
    drawWheel(state.picks.filter(p => p.available).map(p => p.title));
    renderResult(state.spin);
  }
  syncSpinButton();
}
// Only visible tabs poll, so a forgotten tab costs the server nothing.
let pollTimer;
async function poll() {
  clearTimeout(pollTimer);
  if (document.hidden) return;
  try { apply(await api('state' + (state ? `?rev=${state.rev}` : ''))); } catch { /* try again next time */ }
  clearTimeout(pollTimer);
  if (!document.hidden) pollTimer = setTimeout(poll, POLL_MS);
}

function route() {
  const request = location.hash === '#request';
  $('page-request').hidden = !request;
  $('page-wheel').hidden = request;
  document.querySelectorAll('nav a').forEach(a => a.classList.toggle('on', (a.hash === '#request') === request));
  if (!request && !animating) render(); // the canvas has no size while hidden
}

$('spin').onclick = () => act($('spin'), async () => apply(await api('spin', {})));
$('refresh').onclick = () => act($('refresh'), async () => { await loadCatalog(true); await poll(); });
$('more').onclick = () => act($('more'), () => { limit += 96; return loadCatalog(); });
let typing;
$('filter').oninput = () => { clearTimeout(typing); limit = 48; typing = setTimeout(loadCatalog, 250); };
$('search').onsubmit = e => {
  e.preventDefault();
  act(e.submitter || $('search').querySelector('button'), async () => {
    $('search-note').textContent = 'Searching…';
    found = [];
    renderFound();
    try {
      found = (await api('search?' + new URLSearchParams({ kind: $('kind').value, q: $('term').value }))).items;
      $('search-note').textContent = found.length ? '' : 'Nothing found. Check the spelling?';
    } catch (err) {
      $('search-note').textContent = err.message;
    }
    renderFound();
  });
};
$('admin').onclick = () => {
  if (password) return setPassword('');
  $('password').value = '';
  $('login').returnValue = '';
  $('login').showModal();
};
$('login').onclose = () => { if ($('login').returnValue === 'ok' && $('password').value) setPassword($('password').value); };
$('name').value = localStorage.getItem('name') || '';
document.onvisibilitychange = () => { if (!document.hidden) poll(); };
window.onhashchange = route;
window.onresize = () => { if (!animating) render(); };

route();
poll().then(() => loadCatalog()).then(poll);
