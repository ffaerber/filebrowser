'use strict';

/* ================================================================ helpers */

const $ = (sel, el = document) => el.querySelector(sel);
const SVG_NS = 'http://www.w3.org/2000/svg';
const CSRF = { 'X-Requested-With': 'filebrowser' };

/** Build a DOM element. Children may be nodes, strings, arrays or null. */
function h(tag, props, ...children) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(props || {})) {
    if (v == null || v === false) continue;
    if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
    else if (k === 'class') el.className = v;
    else if (k === 'value') el.value = v;
    else if (typeof v !== 'string' && k in el) el[k] = v;
    else el.setAttribute(k, v === true ? '' : v);
  }
  for (const c of children.flat(Infinity)) {
    if (c != null && c !== false) el.append(c instanceof Node ? c : String(c));
  }
  return el;
}

/** Replace an element's children; accepts nested arrays and skips null/false. */
function fill(el, ...children) {
  el.replaceChildren(...children.flat(Infinity)
    .filter((c) => c != null && c !== false)
    .map((c) => (c instanceof Node ? c : String(c))));
}

const ICONS = {
  folder: 'M10 4H4c-1.1 0-2 .9-2 2v12c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V8c0-1.1-.9-2-2-2h-8l-2-2z',
  file: 'M14 2H6c-1.1 0-2 .9-2 2v16c0 1.1.9 2 2 2h12c1.1 0 2-.9 2-2V8l-6-6zm-1 7V3.5L18.5 9H13z',
  text: 'M14 2H6c-1.1 0-2 .9-2 2v16c0 1.1.9 2 2 2h12c1.1 0 2-.9 2-2V8l-6-6zM8 13h8v2H8v-2zm0 4h8v2H8v-2zm5-8V3.5L18.5 9H13z',
  image: 'M21 19V5c0-1.1-.9-2-2-2H5c-1.1 0-2 .9-2 2v14c0 1.1.9 2 2 2h14c1.1 0 2-.9 2-2zM8.5 13.5l2.5 3.01L14.5 12l4.5 6H5l3.5-4.5z',
  video: 'M18 4l2 4h-3l-2-4h-2l2 4h-3l-2-4H8l2 4H7L5 4H4c-1.1 0-2 .9-2 2v12c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V4h-4z',
  audio: 'M12 3v10.55c-.59-.34-1.27-.55-2-.55-2.21 0-4 1.79-4 4s1.79 4 4 4 4-1.79 4-4V7h4V3h-6z',
  pdf: 'M20 2H8c-1.1 0-2 .9-2 2v12c0 1.1.9 2 2 2h12c1.1 0 2-.9 2-2V4c0-1.1-.9-2-2-2zm-8.5 7.5c0 .83-.67 1.5-1.5 1.5H9v2H7.5V7H10c.83 0 1.5.67 1.5 1.5v1zm5 2c0 .83-.67 1.5-1.5 1.5h-2.5V7H15c.83 0 1.5.67 1.5 1.5v3zm4-3H19v1h1.5V11H19v2h-1.5V7h3v1.5zM9 9.5h1v-1H9v1zM4 6H2v14c0 1.1.9 2 2 2h14v-2H4V6zm10 5.5h1v-3h-1v3z',
  rtf: 'M14 2H6c-1.1 0-2 .9-2 2v16c0 1.1.9 2 2 2h12c1.1 0 2-.9 2-2V8l-6-6zM7 12h10v1.5H7V12zm0 3h10v1.5H7V15zm0 3h6v1.5H7V18zm6-9V3.5L18.5 9H13z',
  archive: 'M20.54 5.23l-1.39-1.68C18.88 3.21 18.47 3 18 3H6c-.47 0-.88.21-1.16.55L3.46 5.23C3.17 5.57 3 6.02 3 6.5V19c0 1.1.9 2 2 2h14c1.1 0 2-.9 2-2V6.5c0-.48-.17-.93-.46-1.27zM12 17.5L6.5 12H10v-2h4v2h3.5L12 17.5zM5.12 5l.81-1h12l.94 1H5.12z',
};

function icon(name) {
  const svg = document.createElementNS(SVG_NS, 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('class', `icon icon-${name}`);
  svg.setAttribute('aria-hidden', 'true');
  const p = document.createElementNS(SVG_NS, 'path');
  p.setAttribute('d', ICONS[name] || (name === 'rtfd' ? ICONS.rtf : ICONS.file));
  svg.append(p);
  return svg;
}

function fmtSize(n) {
  if (n < 1024) return `${n} B`;
  const units = ['KB', 'MB', 'GB', 'TB', 'PB'];
  let i = -1;
  do { n /= 1024; i++; } while (n >= 1024 && i < units.length - 1);
  return `${n.toFixed(n < 10 ? 1 : 0)} ${units[i]}`;
}
const fmtDate = (s) => (s ? new Date(s * 1000).toLocaleString() : '');
const joinPath = (...parts) => parts.filter(Boolean).join('/').replace(/\/+/g, '/').replace(/^\/|\/$/g, '');
const parentPath = (p) => (p.includes('/') ? p.slice(0, p.lastIndexOf('/')) : '');
const baseName = (p) => p.slice(p.lastIndexOf('/') + 1);
const qs = (params) => new URLSearchParams(params).toString();
const hashFor = (path) => '#/' + path.split('/').filter(Boolean).map(encodeURIComponent).join('/');

function pathFromHash() {
  try {
    return location.hash.replace(/^#\/?/, '').split('/').filter(Boolean).map(decodeURIComponent).join('/');
  } catch {
    return '';
  }
}

const TEXT_MIME = /^(text\/|application\/(json|ld\+json|javascript|xml|x-sh|x-csh|yaml|x-yaml|toml|x-toml|sql|x-httpd-php|x-perl|x-python|typescript|x-tex))/;
const TEXT_EXT = /\.(md|markdown|txt|log|ini|conf|cfg|env|rs|go|py|rb|ts|tsx|jsx|vue|svelte|c|h|cpp|hpp|cc|java|kt|kts|swift|cs|php|lua|pl|sh|bash|zsh|fish|ps1|bat|yml|yaml|toml|json|jsonc|xml|html?|css|scss|sass|less|sql|gitignore|dockerignore|editorconfig|csv|tsv|tex|properties|gradle|lock|nix|tf|hcl|graphql|proto|service|desktop)$/i;

function isText(e) {
  const m = e.mime || '';
  if (m === 'image/svg+xml') return false;
  if (TEXT_MIME.test(m) || TEXT_EXT.test(e.name)) return true;
  // Extension-less files such as Makefile, LICENSE or Dockerfile.
  return m === 'application/octet-stream' && !e.name.includes('.') && e.size < 1 << 20;
}

const isRtfd = (e) => e.is_dir && /\.rtfd$/i.test(e.name);
/** Folders open as folders, except Apple .rtfd bundles, which open as documents. */
const opensAsFolder = (e) => e.is_dir && !isRtfd(e);

function kindOf(e) {
  if (e.is_dir) return isRtfd(e) ? 'rtfd' : 'folder';
  const m = e.mime || '';
  if (/\.rtf$/i.test(e.name) || m === 'application/rtf' || m === 'text/rtf') return 'rtf';
  if (m.startsWith('image/')) return 'image';
  if (m.startsWith('video/')) return 'video';
  if (m.startsWith('audio/')) return 'audio';
  if (m === 'application/pdf') return 'pdf';
  if (isText(e)) return 'text';
  if (/zip|tar|gzip|7z|rar|bzip|xz|zstd/.test(m)) return 'archive';
  return 'file';
}

function validName(n) {
  return n && n !== '.' && n !== '..' && !/[/\\\0]/.test(n);
}

function toast(msg, kind = 'info') {
  const t = h('div', { class: `toast ${kind}` }, msg);
  $('#toasts').append(t);
  setTimeout(() => t.remove(), kind === 'error' ? 6000 : 3000);
}

async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    const ta = h('textarea', { value: text });
    document.body.append(ta);
    ta.select();
    document.execCommand('copy');
    ta.remove();
  }
}

function triggerDownload(url) {
  const a = h('a', { href: url, download: '' });
  document.body.append(a);
  a.click();
  a.remove();
}

/* ==================================================================== API */

class ApiError extends Error {
  constructor(status, message) {
    super(message);
    this.status = status;
  }
}

async function api(method, url, body, opts = {}) {
  const headers = { ...CSRF };
  let payload = body;
  if (body !== undefined && typeof body !== 'string' && !(body instanceof Blob)) {
    headers['Content-Type'] = 'application/json';
    payload = JSON.stringify(body);
  }
  const res = await fetch(url, { method, headers, body: payload, credentials: 'same-origin' });
  if (res.status === 401 && !opts.noAuthRedirect) {
    S.user = null;
    renderLogin('Your session has expired. Please sign in again.');
    throw new ApiError(401, 'Session expired');
  }
  if (!res.ok) {
    let msg = res.statusText || `HTTP ${res.status}`;
    try { msg = (await res.json()).error || msg; } catch { /* not JSON */ }
    throw new ApiError(res.status, msg);
  }
  if (opts.text) return res.text();
  const ct = res.headers.get('content-type') || '';
  return ct.includes('json') ? res.json() : null;
}

/** Run an action, reporting failures as a toast. */
async function attempt(fn) {
  try {
    return await fn();
  } catch (e) {
    if (e.status !== 401) toast(e.message, 'error');
    return undefined;
  }
}

/* ================================================================ dialogs */

/** Open a modal. `build(close)` returns its content; resolves with close's argument. */
function openDialog(build, cls = '') {
  return new Promise((resolve) => {
    const dlg = h('dialog', { class: `dialog ${cls}` });
    let done = false;
    const close = (v) => {
      if (done) return;
      done = true;
      dlg.close();
      dlg.remove();
      resolve(v);
    };
    dlg.addEventListener('cancel', (e) => { e.preventDefault(); close(undefined); });
    dlg.append(build(close));
    document.body.append(dlg);
    dlg.showModal();
    const f = dlg.querySelector('[autofocus]');
    if (f) {
      f.focus();
      if (f.dataset.selectStem && f.setSelectionRange) {
        const dot = f.value.lastIndexOf('.');
        f.setSelectionRange(0, dot > 0 ? dot : f.value.length);
      } else if (f.select) {
        f.select();
      }
    }
  });
}

const dialogButtons = (close, okLabel, okClass = 'primary') =>
  h('div', { class: 'actions' },
    h('button', { type: 'button', onclick: () => close(undefined) }, 'Cancel'),
    h('button', { type: 'submit', class: okClass }, okLabel));

function promptDialog(title, label, value = '', okLabel = 'OK', selectStem = false) {
  return openDialog((close) => {
    const input = h('input', { type: 'text', value, autofocus: true, required: true, 'data-select-stem': selectStem ? '1' : null });
    return h('form', { onsubmit: (e) => { e.preventDefault(); close(input.value.trim() || undefined); } },
      h('h2', {}, title), h('label', {}, label, input), dialogButtons(close, okLabel));
  });
}

function confirmDialog(title, message, okLabel = 'OK', danger = false) {
  return openDialog((close) =>
    h('form', { onsubmit: (e) => { e.preventDefault(); close(true); } },
      h('h2', {}, title), h('p', {}, message),
      h('div', { class: 'actions' },
        h('button', { type: 'button', onclick: () => close(false) }, 'Cancel'),
        h('button', { type: 'submit', class: danger ? 'primary danger-bg' : 'primary', autofocus: true }, okLabel))),
  ).then((v) => v === true);
}

function chooseDialog(title, message, choices) {
  return openDialog((close) =>
    h('div', {},
      h('h2', {}, title), h('p', {}, message),
      h('div', { class: 'actions' },
        choices.map((c, i) => h('button', { class: c.cls || '', autofocus: i === choices.length - 1, onclick: () => close(c.value) }, c.label)))));
}

/** A form dialog whose submit handler may fail; errors are shown inline. */
function formDialog(title, fields, okLabel, onSubmit, cls = '') {
  return openDialog((close) => {
    const err = h('p', { class: 'error' });
    const form = h('form', {
      onsubmit: async (e) => {
        e.preventDefault();
        err.textContent = '';
        try {
          close(await onSubmit());
        } catch (x) {
          err.textContent = x.message;
        }
      },
    }, h('h2', {}, title), fields, err, dialogButtons(close, okLabel));
    return form;
  }, cls);
}

/* ================================================================== state */

const S = {
  user: null,
  path: '',
  listing: null,
  selected: new Set(),
  sort: { key: 'name', asc: true },
  view: 'files',
  search: null,
  searchTerm: '',
  el: {},
};

const appCtx = {
  url: (path, inline) => '/api/files/download?' + qs(inline ? { path, inline: true } : { path }),
  text: (path) => api('GET', '/api/files/content?' + qs({ path }), undefined, { text: true }),
  save: (path, text) => api('PUT', '/api/files/content?' + qs({ path }), text),
  canEdit: () => S.user.perms.write,
  openLink: (path) => navigate(path),
};

/* ================================================================== login */

/** Public share links are allowed on this server. */
const sharesOn = () => S.auth?.shares !== false;
/** The page elsewhere that makes a link to the file at path, if there is one
 *  (--share-page). It gets the path below the served folder, the user's own
 *  folder included. Who may share is for that page to say. */
const sharePage = (path) => {
  const full = encodeURIComponent(joinPath(S.user?.scope, path));
  return S.auth?.share_page?.replace('{path}', () => full);
};

function renderLogin(msg) {
  closePreview();
  const auth = S.auth || { local_login: true, oidc: null };
  const err = h('p', { class: 'error' }, msg || '');
  const sso = auth.oidc
    ? h('a', { class: 'button primary sso', href: '/api/auth/oidc/login' }, `Sign in with ${auth.oidc.name}`)
    : null;
  let form = null;
  let focus = sso;
  if (auth.local_login) {
    const user = h('input', { name: 'username', autocomplete: 'username', required: true });
    const pass = h('input', { name: 'password', type: 'password', autocomplete: 'current-password', required: true });
    const submit = async (e) => {
      e.preventDefault();
      err.textContent = '';
      try {
        const r = await api('POST', '/api/login', { username: user.value, password: pass.value }, { noAuthRedirect: true });
        S.user = r.user;
        renderShell();
        loadPath(pathFromHash());
      } catch (x) {
        err.textContent = x.message;
        pass.select();
      }
    };
    form = h('form', { onsubmit: submit },
      h('label', {}, 'Username', user),
      h('label', {}, 'Password', pass),
      h('button', { type: 'submit', class: sso ? '' : 'primary' }, sso ? 'Sign in with password' : 'Sign in'));
    if (!sso) focus = user;
  }
  fill($('#root'),
    h('div', { class: 'login' },
      h('div', { class: 'card' },
        h('div', { class: 'logo' }, icon('folder'), 'File Browser'),
        err,
        sso,
        sso && form ? h('div', { class: 'divider' }, 'or') : null,
        form,
        auth.header
          ? [h('p', {}, 'You are not signed in. This File Browser is opened through a sign-in page in front of it; sign in there and come back.'),
            h('button', { class: 'primary', onclick: () => location.reload() }, 'Try again')]
          : (!sso && !form ? h('p', {}, 'Sign-in is not configured.') : null))));
  if (focus) focus.focus();
}

async function logout() {
  const r = await attempt(() => api('POST', '/api/logout'));
  // Also end the identity provider's session, which redirects back here.
  if (r?.redirect) { location.href = r.redirect; return; }
  S.user = null;
  history.replaceState(null, '', '/');
  renderLogin();
}

/* ================================================================== shell */

function renderShell() {
  const p = S.user.perms;
  const search = h('input', {
    type: 'search', class: 'search', placeholder: 'Search this folder…', 'aria-label': 'Search',
    onkeydown: (e) => {
      if (e.key === 'Enter') doSearch(search.value);
      if (e.key === 'Escape') { search.value = ''; clearSearch(); }
    },
  });
  S.el = {
    crumbs: h('nav', { class: 'crumbs', 'aria-label': 'Breadcrumb' }),
    actions: h('div', { class: 'actions-bar' }),
    content: h('main', { class: 'content' }),
    uploads: h('div', { class: 'uploads hidden' }),
    search,
  };
  fill($('#root'),
    h('header', { class: 'topbar' },
      h('a', { class: 'logo', href: '#/' }, icon('folder'), 'File Browser'),
      search,
      h('div', { class: 'menu' },
        (p.share || p.admin) && sharesOn() ? h('button', { onclick: showShares }, 'Shares') : null,
        p.admin ? h('button', { onclick: showUsers }, 'Users') : null,
        S.user.source === 'header'
          ? h('span', { class: 'button static', title: 'Signed in through the sign-in page in front' }, S.user.username)
          : S.user.source === 'oidc'
          ? (S.auth?.oidc?.account_url
            ? h('a', { class: 'button', href: S.auth.oidc.account_url, target: '_blank', rel: 'noopener', title: `Manage your account in ${S.auth.oidc.name}` }, S.user.username)
            : h('span', { class: 'button static' }, S.user.username))
          : h('button', { onclick: changePassword, title: 'Change password' }, S.user.username),
        S.user.source === 'header' ? null : h('button', { onclick: logout }, 'Sign out'))),
    h('div', { class: 'toolbar' }, S.el.crumbs, S.el.actions),
    S.el.content,
    S.el.uploads);
  setupDrop(S.el.content);
}

function navigate(path) {
  const hash = hashFor(path);
  if (location.hash === hash) loadPath(path);
  else location.hash = hash;
}

async function loadPath(path) {
  if (!S.user) return;
  let listing;
  try {
    listing = await api('GET', '/api/files?' + qs({ path }));
  } catch (e) {
    if (e.status === 401) return;
    toast(e.message, 'error');
    if (path) navigate(parentPath(path));
    return;
  }
  if (!listing.is_dir) {
    // A file link: show its folder and open the file.
    await loadPath(parentPath(path));
    openPreview(listing, appCtx, () => (S.listing?.entries || []));
    return;
  }
  const changedDir = S.path !== path || S.view !== 'files';
  S.path = path;
  S.listing = listing;
  S.view = 'files';
  if (changedDir) {
    S.selected.clear();
    S.search = null;
    if (S.el.search) S.el.search.value = '';
  } else {
    const present = new Set(listing.entries.map((e) => e.path));
    for (const p of S.selected) if (!present.has(p) && !S.search) S.selected.delete(p);
  }
  document.title = (path ? baseName(path) : 'Home') + ' · File Browser';
  renderFiles();
}

const refresh = () => (S.search ? doSearch(S.searchTerm) : loadPath(S.path));

function renderCrumbs(extra) {
  const parts = S.path ? S.path.split('/') : [];
  const items = [h('a', { href: '#/' }, 'Home')];
  parts.forEach((part, i) => {
    items.push(h('span', { class: 'sep' }, '/'));
    const p = parts.slice(0, i + 1).join('/');
    items.push(i === parts.length - 1 && !extra ? h('span', { class: 'current' }, part) : h('a', { href: hashFor(p) }, part));
  });
  if (extra) items.push(h('span', { class: 'sep' }, '›'), h('span', { class: 'current' }, extra));
  fill(S.el.crumbs, ...items);
}

function currentEntries() {
  const list = [...(S.search ?? S.listing?.entries ?? [])];
  const { key, asc } = S.sort;
  const dir = asc ? 1 : -1;
  list.sort((a, b) => {
    if (a.is_dir !== b.is_dir) return a.is_dir ? -1 : 1;
    let c = 0;
    if (key === 'size') c = a.size - b.size;
    else if (key === 'modified') c = a.modified - b.modified;
    if (c === 0) c = a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: 'base' });
    return c * dir;
  });
  return list;
}

function renderActions() {
  const p = S.user.perms;
  const sel = [...S.selected];
  const n = sel.length;
  const b = (label, fn, cls) => h('button', { onclick: fn, class: cls || '' }, label);
  const a = S.el.actions;
  fill(a);
  if (n === 0) {
    if (p.write && !S.search) {
      a.append(b('New folder', newFolder), b('New file', newFile), b('Upload files', () => pickFiles(false)), b('Upload folder', () => pickFiles(true)));
    }
    if (!S.search) a.append(b('Download folder', () => triggerDownload(appCtx.url(S.path))));
    if (p.share && sharesOn() && !S.search) a.append(b('Share folder', () => shareDialog(S.path)));
    return;
  }
  a.append(h('span', { class: 'count' }, `${n} selected`), b('Download', downloadSelected));
  if (n === 1 && p.share && sharesOn()) a.append(b('Share', () => shareDialog(sel[0])));
  if (n === 1 && sharePage(sel[0]) && !currentEntries().find((e) => e.path === sel[0])?.is_dir) {
    a.append(h('a', { class: 'button', href: sharePage(sel[0]), target: '_blank', rel: 'noopener' }, 'Share'));
  }
  if (n === 1 && p.write) a.append(b('Rename', () => renameEntry(sel[0])));
  if (p.write) a.append(b('Move', () => moveCopy(sel, false)), b('Copy', () => moveCopy(sel, true)));
  if (p.delete) a.append(b('Delete', () => deleteEntries(sel), 'danger'));
  a.append(b('Clear', () => { S.selected.clear(); renderFiles(); }, 'ghost'));
}

function renderFiles() {
  if (S.view !== 'files') return;
  renderCrumbs(S.search ? `Search: ${S.searchTerm}` : null);
  renderActions();
  const c = S.el.content;
  const list = currentEntries();
  fill(c);
  if (S.search) {
    c.append(h('div', { class: 'notice' },
      `${list.length}${list.length >= 500 ? '+' : ''} result${list.length === 1 ? '' : 's'} for “${S.searchTerm}”`,
      h('button', { class: 'link', onclick: clearSearch }, 'Clear search')));
  }
  if (!list.length) {
    c.append(h('div', { class: 'empty' },
      S.search ? 'No matches.' : 'This folder is empty.',
      S.user.perms.write && !S.search ? h('p', {}, 'Drop files here to upload them.') : null));
    return;
  }
  const allSel = list.every((e) => S.selected.has(e.path));
  const th = (key, label) => h('th', {
    class: `sortable ${S.sort.key === key ? (S.sort.asc ? 'asc' : 'desc') : ''}`,
    onclick: () => { S.sort = { key, asc: S.sort.key === key ? !S.sort.asc : true }; renderFiles(); },
  }, label);
  c.append(h('table', { class: 'files' },
    h('thead', {}, h('tr', {},
      h('th', { class: 'check' }, h('input', {
        type: 'checkbox', checked: allSel, 'aria-label': 'Select all',
        onchange: (e) => { list.forEach((x) => (e.target.checked ? S.selected.add(x.path) : S.selected.delete(x.path))); renderFiles(); },
      })),
      th('name', 'Name'), th('size', 'Size'), th('modified', 'Modified'))),
    h('tbody', {}, list.map(fileRow))));
}

function fileRow(e) {
  const sel = S.selected.has(e.path);
  const toggle = () => {
    if (S.selected.has(e.path)) S.selected.delete(e.path); else S.selected.add(e.path);
    renderFiles();
  };
  return h('tr', {
    class: sel ? 'selected' : '',
    onclick: (ev) => { if (!ev.target.closest('a, input')) toggle(); },
    ondblclick: (ev) => { if (!ev.target.closest('a, input')) openEntry(e); },
  },
  h('td', { class: 'check' }, h('input', { type: 'checkbox', checked: sel, 'aria-label': `Select ${e.name}`, onchange: toggle })),
  h('td', { class: 'name' }, h('div', { class: 'name-cell' },
    icon(kindOf(e)),
    h('a', {
      href: opensAsFolder(e) ? hashFor(e.path) : '#',
      onclick: (ev) => { if (!opensAsFolder(e)) { ev.preventDefault(); openEntry(e); } },
    }, e.name),
    S.search && parentPath(e.path) ? h('span', { class: 'dim' }, `in /${parentPath(e.path)}`) : null,
    e.is_symlink ? h('span', { class: 'badge' }, 'link') : null)),
  h('td', { class: 'size' }, e.is_dir ? '—' : fmtSize(e.size)),
  h('td', { class: 'date' }, fmtDate(e.modified)));
}

function openEntry(e) {
  if (opensAsFolder(e)) navigate(e.path);
  else openPreview(e, appCtx, currentEntries);
}

/* ================================================================ actions */

async function doSearch(term) {
  term = term.trim();
  if (!term) return clearSearch();
  const results = await attempt(() => api('GET', '/api/files/search?' + qs({ path: S.path, q: term })));
  if (!results) return;
  S.view = 'files';
  S.search = results;
  S.searchTerm = term;
  S.selected.clear();
  renderFiles();
}

function clearSearch() {
  if (!S.search) return;
  S.search = null;
  S.selected.clear();
  renderFiles();
}

async function newFolder() {
  const name = await promptDialog('New folder', 'Name', '', 'Create');
  if (!name) return;
  if (!validName(name)) return toast('Invalid name', 'error');
  if (await attempt(() => api('POST', '/api/files/mkdir?' + qs({ path: joinPath(S.path, name) }))) !== undefined) refresh();
}

async function newFile() {
  const name = await promptDialog('New file', 'Name', '', 'Create');
  if (!name) return;
  if (!validName(name)) return toast('Invalid name', 'error');
  const path = joinPath(S.path, name);
  const ok = await attempt(() => api('POST', '/api/files/upload?' + qs({ path }), new Blob([])));
  if (ok === undefined) return;
  await loadPath(S.path);
  const entry = S.listing.entries.find((x) => x.path === path);
  if (entry) openPreview({ ...entry, forceText: true }, appCtx, currentEntries);
}

async function renameEntry(path) {
  const old = baseName(path);
  const name = await promptDialog('Rename', 'New name', old, 'Rename', true);
  if (!name || name === old) return;
  if (!validName(name)) return toast('Invalid name', 'error');
  const to = joinPath(parentPath(path), name);
  const r = await attempt(() => api('POST', '/api/files/move', { from: path, to }));
  if (r !== undefined) { S.selected.clear(); refresh(); }
}

async function moveCopy(paths, copy) {
  const dest = await folderPicker(copy ? 'Copy to' : 'Move to', copy ? 'Copy here' : 'Move here', parentPath(paths[0]));
  if (dest === undefined) return;
  let overwriteAll = false;
  for (const from of paths) {
    const to = joinPath(dest, baseName(from));
    if (!copy && from === to) continue;
    try {
      await api('POST', '/api/files/move', { from, to, copy, overwrite: overwriteAll });
    } catch (e) {
      if (e.status !== 409 || !S.user.perms.delete) { toast(`${baseName(from)}: ${e.message}`, 'error'); continue; }
      const c = await chooseDialog('Already exists', `“${to || '/'}” already exists.`, [
        { label: 'Skip', value: 'skip' },
        { label: 'Replace', value: 'one', cls: 'danger' },
        { label: 'Replace all', value: 'all', cls: 'danger' },
      ]);
      if (c === 'all') overwriteAll = true;
      if (c === 'one' || c === 'all') {
        await attempt(() => api('POST', '/api/files/move', { from, to, copy, overwrite: true }));
      }
    }
  }
  S.selected.clear();
  refresh();
  toast(copy ? 'Copied' : 'Moved', 'success');
}

/** Folder chooser for move/copy. Resolves with a path or undefined. */
function folderPicker(title, okLabel, start) {
  return openDialog((close) => {
    let cur = start;
    const pathEl = h('div', { class: 'picker-path' });
    const list = h('div', { class: 'picker' });
    async function show(p) {
      const l = await attempt(() => api('GET', '/api/files?' + qs({ path: p })));
      if (!l) return;
      cur = p;
      pathEl.textContent = '/' + p;
      const dirs = l.entries.filter((e) => e.is_dir);
      fill(list,
        p ? h('button', { type: 'button', onclick: () => show(parentPath(p)) }, icon('folder'), '..') : null,
        dirs.map((d) => h('button', { type: 'button', onclick: () => show(d.path) }, icon('folder'), d.name)),
        !dirs.length && !p ? h('div', { class: 'empty' }, 'No folders') : null);
    }
    show(cur);
    return h('form', { onsubmit: (e) => { e.preventDefault(); close(cur); } },
      h('h2', {}, title), pathEl, list, dialogButtons(close, okLabel));
  }, 'wide');
}

async function deleteEntries(paths) {
  const what = paths.length === 1 ? `“${baseName(paths[0])}”` : `${paths.length} items`;
  if (!(await confirmDialog('Delete', `Permanently delete ${what}? This cannot be undone.`, 'Delete', true))) return;
  let failed = 0;
  for (const p of paths) {
    try { await api('DELETE', '/api/files?' + qs({ path: p })); } catch (e) { failed++; toast(`${baseName(p)}: ${e.message}`, 'error'); }
  }
  S.selected.clear();
  refresh();
  if (!failed) toast('Deleted', 'success');
}

function downloadSelected() {
  const sel = [...S.selected];
  if (sel.length === 1) triggerDownload(appCtx.url(sel[0]));
  else triggerDownload('/api/files/archive?' + qs({ paths: JSON.stringify(sel) }));
}

/* ================================================================ uploads */

const U = { queue: [], items: [], running: false, overwriteAll: false, frame: 0 };

function pickFiles(folder) {
  const input = h('input', { type: 'file', multiple: true, webkitdirectory: folder });
  input.addEventListener('change', () => {
    const files = [...input.files].map((f) => ({ file: f, rel: f.webkitRelativePath || f.name }));
    if (files.length) enqueueUploads(files, S.path);
  });
  input.click();
}

function setupDrop(el) {
  let depth = 0;
  const accepts = (e) => S.user?.perms.write && S.view === 'files' && !S.search && [...e.dataTransfer.types].includes('Files');
  el.addEventListener('dragenter', (e) => { if (accepts(e)) { depth++; el.classList.add('drag'); } });
  el.addEventListener('dragover', (e) => { if (accepts(e)) { e.preventDefault(); e.dataTransfer.dropEffect = 'copy'; } });
  el.addEventListener('dragleave', () => { if (--depth <= 0) { depth = 0; el.classList.remove('drag'); } });
  el.addEventListener('drop', async (e) => {
    depth = 0;
    el.classList.remove('drag');
    if (!accepts(e)) return;
    e.preventDefault();
    const dest = S.path;
    enqueueUploads(await filesFromDrop(e.dataTransfer), dest);
  });
}

async function filesFromDrop(dt) {
  const entries = [...dt.items].map((i) => i.webkitGetAsEntry && i.webkitGetAsEntry()).filter(Boolean);
  if (!entries.length) return [...dt.files].map((f) => ({ file: f, rel: f.name }));
  const out = [];
  async function walk(entry, prefix) {
    if (entry.isFile) {
      const file = await new Promise((res, rej) => entry.file(res, rej));
      out.push({ file, rel: prefix + entry.name });
    } else if (entry.isDirectory) {
      const reader = entry.createReader();
      let batch;
      do {
        batch = await new Promise((res, rej) => reader.readEntries(res, rej));
        for (const child of batch) await walk(child, `${prefix}${entry.name}/`);
      } while (batch.length);
    }
  }
  for (const en of entries) await walk(en, '');
  return out;
}

function enqueueUploads(files, dest) {
  for (const f of files) {
    const it = { file: f.file, path: joinPath(dest, f.rel), status: 'queued', loaded: 0, total: f.file.size };
    U.queue.push(it);
    U.items.push(it);
  }
  renderUploads();
  if (!U.running) runUploads();
}

async function runUploads() {
  U.running = true;
  U.overwriteAll = false;
  while (U.queue.length) await uploadOne(U.queue.shift());
  U.running = false;
  renderUploads();
  if (S.view === 'files' && !S.search) loadPath(S.path);
  const failed = U.items.filter((i) => i.status === 'failed').length;
  if (failed) toast(`${failed} upload${failed === 1 ? '' : 's'} failed`, 'error');
  else toast('Upload complete', 'success');
  setTimeout(() => { if (!U.running) { U.items = []; renderUploads(); } }, failed ? 15000 : 4000);
}

function xhrUpload(it, overwrite) {
  return new Promise((resolve) => {
    const x = new XMLHttpRequest();
    x.open('POST', '/api/files/upload?' + qs({ path: it.path, overwrite }));
    x.setRequestHeader('X-Requested-With', 'filebrowser');
    x.upload.onprogress = (e) => { it.loaded = e.loaded; renderUploads(); };
    x.onload = () => {
      let msg = '';
      try { msg = JSON.parse(x.responseText).error; } catch { /* empty */ }
      resolve({ status: x.status, msg });
    };
    x.onerror = () => resolve({ status: 0, msg: 'network error' });
    x.send(it.file);
  });
}

async function uploadOne(it) {
  it.status = 'uploading';
  renderUploads();
  let r = await xhrUpload(it, U.overwriteAll);
  if (r.status === 409 && r.msg === 'file already exists') {
    const c = await chooseDialog('File exists', `“${it.path}” already exists.`, [
      { label: 'Skip', value: 'skip' },
      { label: 'Overwrite', value: 'one', cls: 'danger' },
      { label: 'Overwrite all', value: 'all', cls: 'danger' },
    ]);
    if (c === 'all') U.overwriteAll = true;
    if (c !== 'one' && c !== 'all') { it.status = 'skipped'; renderUploads(); return; }
    it.loaded = 0;
    r = await xhrUpload(it, true);
  }
  if (r.status === 401) { U.queue.length = 0; renderLogin('Your session has expired. Please sign in again.'); }
  it.status = r.status >= 200 && r.status < 300 ? 'done' : 'failed';
  it.error = r.msg;
  renderUploads();
}

function renderUploads() {
  if (U.frame) return;
  U.frame = requestAnimationFrame(() => {
    U.frame = 0;
    const el = S.el.uploads;
    if (!el) return;
    el.classList.toggle('hidden', U.items.length === 0);
    const done = U.items.filter((i) => i.status !== 'queued' && i.status !== 'uploading').length;
    fill(el,
      h('div', { class: 'head' }, `Uploads ${done}/${U.items.length}`, h('span', { class: 'spacer' }),
        !U.running ? h('button', { class: 'link', onclick: () => { U.items = []; renderUploads(); } }, 'Dismiss') : null),
      U.items.slice(-200).map((it) => h('div', { class: 'upload-item' },
        h('div', { class: 'row' },
          h('span', { class: 'name', title: it.path }, it.path),
          h('span', { class: `st-${it.status}`, title: it.error || '' }, it.status === 'uploading' ? fmtSize(it.loaded) : it.status)),
        it.status === 'uploading' ? h('progress', { max: it.total || 1, value: it.loaded }) : null)));
  });
}

/* ================================================================ preview */

let activePreview = null;

function closePreview() {
  if (activePreview) activePreview.destroy();
}

/* ============================================================== markdown */

const MD_EXT = /\.(md|markdown|mdown|mkd|mkdn)$/i;
const isMarkdown = (e) => MD_EXT.test(e.name) || e.mime === 'text/markdown';

const scriptLoads = new Map();

/** Load scripts once, on first use. */
function loadScripts(srcs, what) {
  const key = srcs.join(' ');
  if (!scriptLoads.has(key)) {
    const p = Promise.all(srcs.map((src) => new Promise((resolve, reject) => {
      document.head.append(h('script', { src, onload: resolve, onerror: () => reject(new Error(`Could not load the ${what}.`)) }));
    }))).catch((e) => { scriptLoads.delete(key); throw e; });
    scriptLoads.set(key, p);
  }
  return scriptLoads.get(key);
}
const loadMarkdown = () => loadScripts(['/vendor/purify.min.js', '/vendor/marked.umd.js'], 'Markdown renderer');
const loadRtf = () => loadScripts(['/rtf.js'], 'RTF reader');
const loadPlayer = () => loadScripts(['/player.js'], 'media player');

/** Resolve a link in a document against its folder. Null if it leaves the root. */
function resolveRelative(baseDir, href) {
  let p;
  try { p = decodeURIComponent(href.split(/[?#]/)[0]); } catch { return null; }
  if (!p) return null;
  const parts = p.startsWith('/') ? [] : baseDir.split('/').filter(Boolean);
  for (const seg of p.split('/')) {
    if (!seg || seg === '.') continue;
    if (seg === '..') {
      if (!parts.length) return null;
      parts.pop();
    } else parts.push(seg);
  }
  return parts.join('/');
}

const HAS_SCHEME = /^([a-z][a-z0-9+.-]*:|\/\/)/i;

/**
 * Render Markdown into a sanitised element. Relative links open files in the
 * app through `follow(path)`; relative images load from the file's folder.
 */
function renderMarkdown(src, baseDir, ctx, follow) {
  const html = window.DOMPurify.sanitize(window.marked.parse(src, { gfm: true, async: false }), {
    FORBID_TAGS: ['style', 'form', 'button', 'textarea', 'select', 'option'],
    FORBID_ATTR: ['style'],
  });
  // Work in an inert document so nothing (such as an image) loads before
  // the links and images below have been rewritten.
  const inert = new DOMParser().parseFromString('<!doctype html><body><article class="markdown"></article>', 'text/html');
  const root = inert.querySelector('article');
  root.innerHTML = html;

  // Ids from documents could clobber globals; use data attributes for anchors.
  for (const el of root.querySelectorAll('[id], [name]')) { el.removeAttribute('id'); el.removeAttribute('name'); }
  const seen = new Map();
  for (const hd of root.querySelectorAll('h1, h2, h3, h4, h5, h6')) {
    let slug = hd.textContent.trim().toLowerCase().replace(/[^\p{L}\p{N}\s_-]/gu, '').replace(/\s/g, '-');
    const n = seen.get(slug) || 0;
    seen.set(slug, n + 1);
    if (n) slug += `-${n}`;
    hd.dataset.anchor = slug;
  }

  for (const a of root.querySelectorAll('a[href]')) {
    const href = a.getAttribute('href');
    if (href.startsWith('#')) {
      a.addEventListener('click', (ev) => {
        ev.preventDefault();
        let want = href.slice(1);
        try { want = decodeURIComponent(want); } catch { /* keep raw */ }
        want = want.toLowerCase();
        [...root.querySelectorAll('[data-anchor]')].find((x) => x.dataset.anchor === want)?.scrollIntoView({ behavior: 'smooth', block: 'start' });
      });
    } else if (HAS_SCHEME.test(href)) {
      a.target = '_blank';
      a.rel = 'noopener noreferrer';
    } else {
      const path = resolveRelative(baseDir, href);
      if (path === null) { a.removeAttribute('href'); continue; }
      a.setAttribute('href', hashFor(path));
      a.addEventListener('click', (ev) => {
        if (ev.ctrlKey || ev.metaKey || ev.shiftKey || ev.button) return;
        ev.preventDefault();
        follow(path);
      });
    }
  }

  for (const img of root.querySelectorAll('img[src]')) {
    const src = img.getAttribute('src');
    if (/^data:image\//i.test(src)) continue;
    if (HAS_SCHEME.test(src)) {
      // The Content-Security-Policy blocks remote images (no tracking
      // pixels), so offer a link instead.
      const link = inert.createElement('a');
      link.href = src;
      link.target = '_blank';
      link.rel = 'noopener noreferrer';
      link.className = 'remote-image';
      link.textContent = `[image: ${img.getAttribute('alt') || src}]`;
      img.replaceWith(link);
      continue;
    }
    const path = resolveRelative(baseDir, src);
    if (path === null) { img.remove(); continue; }
    img.setAttribute('src', ctx.url(path, true));
    img.setAttribute('loading', 'lazy');
  }
  // Event listeners added above survive adoption into the page.
  return document.adoptNode(root);
}

/* ================================================================ preview */

const lineCount = (text) => {
  let n = 1;
  for (let i = text.indexOf('\n'); i !== -1; i = text.indexOf('\n', i + 1)) n++;
  return n;
};
const lineNumbers = (n) => Array.from({ length: n }, (_, i) => i + 1).join('\n');
const codeViewOf = (text) => h('div', { class: 'code-view' },
  h('pre', { class: 'gutter', 'aria-hidden': 'true' }, lineNumbers(lineCount(text))),
  h('pre', { class: 'code' }, text));

/**
 * Full-screen viewer. `ctx` supplies URLs, text access and `openLink(path)`
 * for links inside documents; `siblings()` the list to step through.
 */
function openPreview(entry, ctx, siblings, onChange = () => refresh()) {
  closePreview();
  const files = siblings().filter((e) => !opensAsFolder(e));
  let idx = files.findIndex((f) => f.path === entry.path);
  if (idx < 0) { files.push(entry); idx = files.length - 1; } else if (entry.forceText) files[idx] = entry;
  const overlay = h('div', { class: 'preview', role: 'dialog', 'aria-modal': 'true' });
  let dirty = false;
  let changed = false;
  let save = null;
  let saveBtn = null;
  let keyHook = null;
  /** Cleans up the current view (e.g. stops a player) before the next one. */
  let teardown = null;

  function setDirty(v) {
    dirty = v;
    overlay.classList.toggle('dirty', v);
    if (saveBtn) saveBtn.disabled = !v;
  }
  const confirmDiscard = async () => !dirty || confirmDialog('Discard changes?', 'You have unsaved changes.', 'Discard', true);

  async function close() {
    if (!(await confirmDiscard())) return;
    destroy();
    if (changed) onChange();
  }
  function destroy() {
    teardown?.();
    teardown = null;
    overlay.remove();
    document.removeEventListener('keydown', onKey, true);
    activePreview = null;
  }
  /** Follow a link inside a document to another file or folder. */
  async function follow(path) {
    if (!(await confirmDiscard())) return;
    destroy();
    if (changed) onChange();
    ctx.openLink(path);
  }
  async function step(d) {
    if (files.length < 2 || !(await confirmDiscard())) return;
    idx = (idx + d + files.length) % files.length;
    show();
  }
  function onKey(e) {
    if (document.querySelector('dialog[open]')) return;
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's') {
      e.preventDefault();
      if (save && dirty) save();
      return;
    }
    if (e.key === 'Escape') {
      e.stopPropagation();
      if (keyHook?.(e)) return; // e.g. closes a menu inside the player
      e.preventDefault();
      close();
      return;
    }
    if (e.target.closest('textarea, input, select, [contenteditable="true"]')) return;
    if (keyHook?.(e)) return;
    if (e.key === 'ArrowRight') { e.preventDefault(); step(1); }
    if (e.key === 'ArrowLeft') { e.preventDefault(); step(-1); }
  }

  async function show() {
    setDirty(false);
    save = null;
    keyHook = null;
    teardown?.();
    teardown = null;
    const e = files[idx];
    const kind = e.forceText ? 'text' : kindOf(e);
    const inline = ctx.url(e.path, true);
    const body = h('div', { class: 'preview-body' });
    const modes = h('div', { class: 'modes', role: 'group', 'aria-label': 'View mode' });
    saveBtn = h('button', { class: 'primary hidden', disabled: true, onclick: () => save && save(), title: 'Save (Ctrl+S)' }, 'Save');
    fill(overlay,
      h('div', { class: 'preview-bar' },
        h('span', { class: 'title' }, icon(kind), h('span', { class: 'name' }, e.name), h('span', { class: 'dirty-mark', title: 'Unsaved changes' }, '●')),
        e.is_dir ? null : h('span', { class: 'dim size' }, fmtSize(e.size)),
        h('span', { class: 'spacer' }),
        modes,
        saveBtn,
        files.length > 1 ? [
          h('button', { onclick: () => step(-1), title: 'Previous (←)', 'aria-label': 'Previous' }, '‹'),
          h('button', { onclick: () => step(1), title: 'Next (→)', 'aria-label': 'Next' }, '›'),
        ] : null,
        kind === 'rtfd' ? h('button', { onclick: () => follow(e.path), title: 'Show the files inside this bundle' }, 'Open as folder') : null,
        h('a', { class: 'button', href: ctx.url(e.path, false), download: kind === 'rtfd' ? `${e.name}.zip` : e.name }, 'Download'),
        h('button', { onclick: close, title: 'Close (Esc)' }, 'Close')),
      body);

    const noPreview = (why) => h('div', { class: 'no-preview' }, icon(kind), h('p', {}, why || 'No preview available for this file.'),
      h('a', { class: 'button', href: ctx.url(e.path, false), download: e.name }, 'Download'));

    if (kind === 'image') body.append(h('img', { src: inline, alt: e.name }));
    else if (kind === 'video' || kind === 'audio') {
      try {
        await loadPlayer();
      } catch {
        // Fall back to the browser's own controls.
        body.append(h(kind, { src: inline, controls: true, autoplay: true }));
        return;
      }
      if (files[idx] !== e) return;
      showMedia(e, kind, inline, body);
    }
    else if (kind === 'pdf') body.append(h('iframe', { src: inline, title: e.name }));
    else if (kind === 'rtf' || kind === 'rtfd') {
      if (e.size > 10 * 1024 * 1024) { body.append(noPreview('This file is too large to open here.')); return; }
      let raw;
      try {
        await loadRtf();
        const docPath = kind === 'rtfd' ? joinPath(e.path, 'TXT.rtf') : e.path;
        const res = await fetch(ctx.url(docPath, true), { credentials: 'same-origin' });
        if (!res.ok) throw new ApiError(res.status, res.status === 404 && kind === 'rtfd' ? 'This bundle has no TXT.rtf document.' : `Could not load the file (${res.status}).`);
        raw = window.RTF.bytesToString(await res.arrayBuffer());
      } catch (x) {
        if (files[idx] === e) body.append(noPreview(x.message));
        return;
      }
      if (files[idx] !== e) return;
      showRtf(e, kind === 'rtfd', raw, body, modes);
    } else if (kind === 'text') {
      if (e.size > 10 * 1024 * 1024) { body.append(noPreview('This file is too large to open here.')); return; }
      let text;
      try {
        text = await ctx.text(e.path);
      } catch (x) {
        if (files[idx] === e) body.append(noPreview(x.status === 400 ? 'This file is not plain text.' : x.message));
        return;
      }
      if (files[idx] !== e) return; // the user moved on while loading
      showText(e, text, body, modes);
    } else body.append(noPreview());
  }

  /** Viewer and editor for text: Markdown renders, everything else gets line numbers. */
  function showText(e, original, body, modesEl) {
    const markdown = isMarkdown(e);
    const editable = ctx.canEdit();
    const modes = markdown
      ? [['view', 'Preview'], ['edit', editable ? 'Edit' : 'Source'], ...(editable ? [['split', 'Split']] : [])]
      : (editable ? [['view', 'View'], ['edit', 'Edit']] : []);
    let mode = e.forceText && editable ? 'edit' : 'view';
    let saved = original;
    let buffer = original;
    let renderTimer = 0;
    body.classList.add('text');

    if (editable) {
      save = async () => {
        saveBtn.disabled = true;
        const content = buffer;
        try {
          await ctx.save(e.path, content);
          saved = content;
          setDirty(buffer !== saved);
          changed = true;
          toast('Saved', 'success');
        } catch (x) {
          saveBtn.disabled = false;
          if (x.status !== 401) toast(x.message, 'error');
        }
      };
    }
    keyHook = (ev) => {
      if (ev.ctrlKey || ev.metaKey || ev.altKey || !editable || mode !== 'view' || ev.key !== 'e') return false;
      ev.preventDefault();
      mode = 'edit';
      render();
      return true;
    };

    const codeView = () => codeViewOf(buffer);

    function markdownPane() {
      const pane = h('div', { class: 'markdown-pane' }, h('div', { class: 'dim loading' }, 'Rendering…'));
      const draw = () => loadMarkdown()
        .then(() => fill(pane, renderMarkdown(buffer, parentPath(e.path), ctx, follow)))
        .catch((x) => fill(pane, h('p', { class: 'error' }, x.message)));
      draw();
      pane.redraw = draw;
      return pane;
    }

    function editor(onInput) {
      const ta = h('textarea', {
        class: 'editor-input', spellcheck: markdown ? 'true' : 'false', wrap: markdown ? 'soft' : 'off',
        readonly: !editable, 'aria-label': `${editable ? 'Edit' : 'Source of'} ${e.name}`,
      });
      ta.value = buffer;
      const wrap = h('div', { class: `editor${markdown ? ' soft-wrap' : ''}` });
      let gutter = null;
      let lines = 0;
      const updateGutter = () => {
        const n = lineCount(buffer);
        if (gutter && n !== lines) { lines = n; gutter.textContent = lineNumbers(n); }
      };
      if (!markdown) {
        gutter = h('pre', { class: 'gutter', 'aria-hidden': 'true' });
        ta.addEventListener('scroll', () => { gutter.scrollTop = ta.scrollTop; });
        updateGutter();
        wrap.append(gutter);
      }
      ta.addEventListener('input', () => {
        buffer = ta.value;
        setDirty(buffer !== saved);
        updateGutter();
        onInput?.();
      });
      ta.addEventListener('keydown', (ev) => {
        if (ev.key === 'Tab' && !ev.shiftKey && editable && !ev.ctrlKey && !ev.metaKey) {
          ev.preventDefault();
          ta.setRangeText(markdown ? '  ' : '\t', ta.selectionStart, ta.selectionEnd, 'end');
          ta.dispatchEvent(new Event('input'));
        }
      });
      wrap.append(ta);
      wrap.input = ta;
      return wrap;
    }

    function render() {
      clearTimeout(renderTimer);
      fill(modesEl, modes.length > 1 ? modes.map(([m, label]) => h('button', {
        class: m === mode ? 'active' : '',
        'aria-pressed': String(m === mode),
        title: m === 'edit' && editable ? 'Edit (E)' : null,
        onclick: () => { if (mode !== m) { mode = m; render(); } },
      }, label)) : null);
      saveBtn.classList.toggle('hidden', !editable);
      let focus = null;
      if (mode === 'view') {
        fill(body, markdown ? markdownPane() : codeView());
      } else if (mode === 'edit') {
        const ed = editor();
        fill(body, ed);
        focus = ed.input;
      } else {
        const pane = markdownPane();
        const ed = editor(() => {
          clearTimeout(renderTimer);
          renderTimer = setTimeout(pane.redraw, 150);
        });
        // Keep the preview roughly level with the text being edited.
        ed.input.addEventListener('scroll', () => {
          const ta = ed.input;
          const ratio = ta.scrollTop / Math.max(1, ta.scrollHeight - ta.clientHeight);
          pane.scrollTop = ratio * (pane.scrollHeight - pane.clientHeight);
        });
        fill(body, h('div', { class: 'split' }, ed, pane));
        focus = ed.input;
      }
      if (focus && editable) focus.focus({ preventScroll: true });
    }
    render();
  }

  /** Video and audio, with the folder's other files of that kind as playlist. */
  function showMedia(e, kind, inline, body) {
    const P = window.Player;
    const queue = files.filter((f) => kindOf(f) === kind);
    const pos = queue.indexOf(e);
    const MAX_SUBTITLE_BYTES = 5 * 1024 * 1024;
    const subtitles = kind === 'video' ? P.subtitleCandidates(e.name, files).map((s) => ({
      label: s.label,
      lang: s.lang,
      load: async () => {
        if (s.entry.size > MAX_SUBTITLE_BYTES) throw new Error('the file is too large');
        const res = await fetch(ctx.url(s.entry.path, true), { credentials: 'same-origin' });
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        return P.decodeText(new Uint8Array(await res.arrayBuffer()));
      },
    })) : [];
    const cover = kind === 'audio' ? P.coverCandidates(e.name, files)[0] : null;
    const player = P.create({
      kind,
      src: inline,
      entry: e,
      downloadUrl: ctx.url(e.path, false),
      resumeKey: `${location.pathname}#${e.path}`,
      subtitles,
      coverUrl: cover ? ctx.url(cover.path, true) : null,
      loadTags: kind === 'audio' ? () => P.fetchTags(inline) : null,
      queue,
      neighbour: (d, wrap) => {
        let i = pos + d;
        if (i < 0 || i >= queue.length) {
          if (!wrap) return null;
          i = (i + queue.length) % queue.length;
        }
        return queue[i] === e ? null : queue[i];
      },
      select: (entry) => {
        idx = files.indexOf(entry);
        show();
      },
    });
    body.classList.add('media');
    body.append(player.el);
    player.el.querySelector('.pqueue .current')?.scrollIntoView({ block: 'nearest' });
    keyHook = player.onKey;
    teardown = player.destroy;
  }

  /** Rich text (RTF) viewer and editor; .rtfd bundles are view-only. */
  function showRtf(e, bundle, raw, body, modesEl) {
    const RTF = window.RTF;
    const editable = !bundle && ctx.canEdit();
    const modes = [['view', 'Preview'], ...(editable ? [['edit', 'Edit']] : []), ['source', 'Source']];
    const lossy = RTF.parse(raw).lossy;
    const attachmentUrl = bundle
      ? (name) => { const p = resolveRelative(e.path, name); return p === null ? null : ctx.url(p, true); }
      : undefined;
    let mode = 'view';
    let saved = raw;
    let current = raw;
    let parsed = RTF.parse(raw);
    let editor = null;
    let editorDirty = false;
    let warned = false;
    body.classList.add('text');

    /** Bring `current` up to date with the editor. */
    function sync() {
      if (editor && editorDirty) {
        current = RTF.serialize(editor);
        parsed = RTF.parse(current);
        editorDirty = false;
      }
    }
    const refreshDirty = () => setDirty(editorDirty || current !== saved);

    if (editable) {
      save = async () => {
        sync();
        if (lossy.size && !warned) {
          const ok = await confirmDialog('Save this document?',
            `Saving rewrites the file. These parts of it can't be kept and will be removed: ${[...lossy].join(', ')}.`, 'Save anyway', true);
          if (!ok) return;
          warned = true;
        }
        saveBtn.disabled = true;
        const content = current;
        try {
          await ctx.save(e.path, content);
          saved = content;
          refreshDirty();
          changed = true;
          toast('Saved', 'success');
        } catch (x) {
          saveBtn.disabled = false;
          if (x.status !== 401) toast(x.message, 'error');
        }
      };
    }
    keyHook = (ev) => {
      if (ev.ctrlKey || ev.metaKey || ev.altKey || !editable || mode !== 'view' || ev.key !== 'e') return false;
      ev.preventDefault();
      mode = 'edit';
      render();
      return true;
    };

    function toolbar(doc) {
      let range = null;
      const remember = () => {
        const sel = getSelection();
        if (sel.rangeCount && doc.contains(sel.getRangeAt(0).commonAncestorContainer)) range = sel.getRangeAt(0).cloneRange();
      };
      document.addEventListener('selectionchange', remember);
      const restore = () => {
        const sel = getSelection();
        const inside = sel.rangeCount && doc.contains(sel.getRangeAt(0).commonAncestorContainer);
        doc.focus({ preventScroll: true });
        // Only fall back to the saved range when focus moved away (e.g. into the size menu).
        if (!inside && range) { sel.removeAllRanges(); sel.addRange(range); }
      };
      const changedDoc = () => doc.dispatchEvent(new Event('input'));
      const exec = (cmd, value) => {
        restore();
        document.execCommand('styleWithCSS', false, false);
        document.execCommand(cmd, false, value);
        remember();
        changedDoc();
      };
      // Font size and colour are applied through the CSSOM rather than with
      // execCommand, which writes style attributes that the CSP blocks.
      /** Split text at the selection edges and return the selected text nodes. */
      const selectedTexts = () => {
        restore();
        const sel = getSelection();
        if (!sel.rangeCount || sel.getRangeAt(0).collapsed) return [];
        const r = sel.getRangeAt(0);
        let { startContainer: sc, startOffset: so, endContainer: ec } = r;
        const eo = r.endOffset;
        if (ec.nodeType === Node.TEXT_NODE && eo < ec.length) ec.splitText(eo);
        if (sc.nodeType === Node.TEXT_NODE && so > 0) {
          const rest = sc.splitText(so);
          if (ec === sc) ec = rest;
          sc = rest;
          so = 0;
        }
        const span = document.createRange();
        span.setStart(sc, so);
        if (ec.nodeType === Node.TEXT_NODE) span.setEnd(ec, ec.length); else span.setEnd(ec, eo);
        const texts = [];
        const walker = document.createTreeWalker(doc, NodeFilter.SHOW_TEXT);
        for (let n = walker.nextNode(); n; n = walker.nextNode()) if (n.data && span.intersectsNode(n)) texts.push(n);
        return texts;
      };
      const reselect = (texts) => {
        if (!texts.length) return;
        getSelection().setBaseAndExtent(texts[0], 0, texts[texts.length - 1], texts[texts.length - 1].length);
        remember();
      };
      const styleSelection = (prop, value) => {
        const texts = selectedTexts();
        for (const t of texts) {
          const wrap = document.createElement('span');
          wrap.style[prop] = value;
          t.replaceWith(wrap);
          wrap.append(t);
        }
        reselect(texts);
        changedDoc();
      };
      const BLOCK_TAGS = /^(P|LI|DIV|TD|TH|H[1-6]|BLOCKQUOTE|UL|OL|TABLE|TR|TBODY)$/;
      /** Move each selected text node out of its formatting elements (links stay). */
      const clearFormatting = () => {
        const texts = selectedTexts();
        for (const t of texts) {
          let x = t;
          for (let a = x.parentElement; a && a !== doc && !BLOCK_TAGS.test(a.tagName); a = x.parentElement) {
            if (a.tagName === 'A') { x = a; continue; }
            const r = document.createRange();
            r.setStart(a, 0);
            r.setEndBefore(x);
            const before = r.extractContents();
            r.setStartAfter(x);
            r.setEnd(a, a.childNodes.length);
            const after = r.extractContents();
            if (before.textContent || before.querySelector?.('img, br')) { const c = a.cloneNode(false); c.append(before); a.before(c); }
            if (after.textContent || after.querySelector?.('img, br')) { const c = a.cloneNode(false); c.append(after); a.after(c); }
            a.replaceWith(x);
          }
        }
        reselect(texts);
        changedDoc();
      };
      const blocksInSelection = () => {
        restore();
        const r = getSelection().rangeCount ? getSelection().getRangeAt(0) : null;
        if (!r) return [];
        return [...doc.querySelectorAll('p, li, div, h1, h2, h3, h4, h5, h6, td')].filter((b) => r.intersectsNode(b) && !b.querySelector('p, li'));
      };
      const align = (a) => () => { for (const b of blocksInSelection()) b.style.textAlign = a; changedDoc(); };
      const toggleList = (tag) => {
        const blocks = blocksInSelection();
        if (!blocks.length) return;
        const sel = getSelection();
        const r = sel.getRangeAt(0);
        const saved = [r.startContainer, r.startOffset, r.endContainer, r.endOffset];
        if (blocks.every((b) => b.tagName === 'LI' && b.parentElement.tagName === tag)) {
          // Take the items out of the list, splitting it where needed.
          for (const li of blocks) {
            const list = li.parentElement;
            const p = document.createElement('p');
            p.style.textAlign = li.style.textAlign;
            p.append(...li.childNodes);
            if (li === list.firstElementChild) list.before(p);
            else if (li === list.lastElementChild) list.after(p);
            else {
              const rest = document.createElement(list.tagName);
              while (li.nextSibling) rest.append(li.nextSibling);
              list.after(p, rest);
            }
            li.remove();
            if (!list.children.length) list.remove();
          }
        } else {
          for (const b of blocks) {
            if (b.tagName === 'LI') {
              const old = b.parentElement;
              if (old.tagName !== tag) { const n = document.createElement(tag); n.append(...old.childNodes); old.replaceWith(n); }
              continue;
            }
            if (b.tagName === 'TD') continue;
            const li = document.createElement('li');
            li.style.textAlign = b.style.textAlign;
            li.append(...b.childNodes);
            const prev = b.previousElementSibling;
            if (prev && prev.tagName === tag) { prev.append(li); b.remove(); } else { const list = document.createElement(tag); list.append(li); b.replaceWith(list); }
            const next = li.parentElement.nextElementSibling;
            if (next && next.tagName === tag) { li.parentElement.append(...next.childNodes); next.remove(); }
          }
        }
        sel.setBaseAndExtent(...saved);
        remember();
        changedDoc();
      };
      const btn = (label, title, fn, cls = '') => h('button', { type: 'button', title, class: cls, onmousedown: (ev) => ev.preventDefault(), onclick: fn }, label);
      const size = h('select', {
        title: 'Font size',
        onchange: () => {
          const pt = size.value;
          size.value = '';
          if (pt) styleSelection('fontSize', `${pt}pt`);
        },
      }, h('option', { value: '' }, 'Size'), [9, 10, 11, 12, 13, 14, 16, 18, 24, 30, 36, 48, 64].map((n) => h('option', { value: String(n) }, `${n}`)));
      const color = h('input', {
        type: 'color', title: 'Text colour', value: '#000000',
        onchange: () => styleSelection('color', color.value),
      });
      const bar = h('div', { class: 'rtf-toolbar', role: 'toolbar', 'aria-label': 'Formatting' },
        btn(h('b', {}, 'B'), 'Bold (Ctrl+B)', () => exec('bold')),
        btn(h('i', {}, 'I'), 'Italic (Ctrl+I)', () => exec('italic')),
        btn(h('u', {}, 'U'), 'Underline (Ctrl+U)', () => exec('underline')),
        btn(h('s', {}, 'S'), 'Strikethrough', () => exec('strikeThrough')),
        h('span', { class: 'sep' }),
        size, color,
        h('span', { class: 'sep' }),
        btn('⯇', 'Align left', align('left')),
        btn('≡', 'Centre', align('center')),
        btn('⯈', 'Align right', align('right')),
        btn('☰', 'Justify', align('justify')),
        h('span', { class: 'sep' }),
        btn('• List', 'Bulleted list', () => toggleList('UL')),
        btn('1. List', 'Numbered list', () => toggleList('OL')),
        h('span', { class: 'sep' }),
        btn('Clear', 'Clear formatting', clearFormatting));
      bar.cleanup = () => document.removeEventListener('selectionchange', remember);
      return bar;
    }

    let cleanupToolbar = null;
    function render() {
      if (mode !== 'edit' && editor) {
        sync();
        editor = null;
        cleanupToolbar?.();
        cleanupToolbar = null;
      }
      fill(modesEl, modes.map(([m, label]) => h('button', {
        class: m === mode ? 'active' : '',
        'aria-pressed': String(m === mode),
        title: m === 'edit' ? 'Edit (E)' : null,
        onclick: () => { if (mode !== m) { mode = m; render(); } },
      }, label)));
      saveBtn.classList.toggle('hidden', !editable);
      if (mode === 'source') {
        fill(body, codeViewOf(current));
        return;
      }
      const doc = RTF.render(parsed, { attachmentUrl });
      if (mode === 'view') {
        fill(body, h('div', { class: 'rtf-pane' }, doc));
        return;
      }
      doc.contentEditable = 'true';
      doc.spellcheck = true;
      doc.setAttribute('role', 'textbox');
      doc.setAttribute('aria-multiline', 'true');
      doc.setAttribute('aria-label', `Edit ${e.name}`);
      doc.addEventListener('input', () => { editorDirty = true; refreshDirty(); });
      doc.addEventListener('paste', (ev) => {
        // Paste as plain text: pasted HTML could carry anything.
        ev.preventDefault();
        document.execCommand('insertText', false, ev.clipboardData.getData('text/plain'));
      });
      doc.addEventListener('drop', (ev) => ev.preventDefault());
      editor = doc;
      const bar = toolbar(doc);
      cleanupToolbar = bar.cleanup;
      fill(body, h('div', { class: 'rtf-pane editing' }, bar, h('div', { class: 'rtf-scroll' }, doc)));
      document.execCommand('defaultParagraphSeparator', false, 'p');
      doc.focus({ preventScroll: true });
    }
    render();
  }

  document.addEventListener('keydown', onKey, true);
  document.body.append(overlay);
  activePreview = { destroy };
  show();
}

/* ================================================================= shares */

const EXPIRY = [['0', 'Never'], ['1', '1 hour'], ['24', '1 day'], ['168', '7 days'], ['720', '30 days']];
const shareUrl = (id) => `${location.origin}/share/${id}`;

async function shareDialog(path) {
  const sel = h('select', {}, EXPIRY.map(([v, l]) => h('option', { value: v }, l)));
  const share = await formDialog(`Share “${baseName(path) || 'Home'}”`,
    [h('p', { class: 'dim' }, 'Anyone with the link can view and download this without signing in.'), h('label', {}, 'Link expires', sel)],
    'Create link',
    () => api('POST', '/api/shares', { path, expires_hours: Number(sel.value) || null }));
  if (share) showLink(shareUrl(share.id));
}

function showLink(url) {
  return openDialog((close) => h('div', {},
    h('h2', {}, 'Share link'),
    h('input', { type: 'text', readonly: true, value: url, autofocus: true }),
    h('div', { class: 'actions' },
      h('button', { onclick: async () => { await copyText(url); toast('Link copied', 'success'); } }, 'Copy link'),
      h('button', { class: 'primary', onclick: () => close() }, 'Done'))));
}

function panel(title, ...extra) {
  S.selected.clear();
  closePreview();
  renderCrumbs(title);
  fill(S.el.actions, h('button', { onclick: () => loadPath(S.path) }, '← Back to files'), ...extra);
  return S.el.content;
}

async function showShares() {
  const list = await attempt(() => api('GET', '/api/shares'));
  if (!list) return;
  S.view = 'shares';
  const c = panel('Share links');
  fill(c);
  if (!list.length) { c.append(h('div', { class: 'empty' }, 'No active share links.')); return; }
  const admin = S.user.perms.admin;
  c.append(h('table', {},
    h('thead', {}, h('tr', {}, h('th', {}, 'Path'), admin ? h('th', {}, 'Owner') : null, h('th', {}, 'Created'), h('th', {}, 'Expires'), h('th', {}))),
    h('tbody', {}, list.map((s) => h('tr', {},
      h('td', {}, '/' + s.path),
      admin ? h('td', {}, s.owner) : null,
      h('td', { class: 'date' }, fmtDate(s.created)),
      h('td', { class: 'date' }, s.expires ? fmtDate(s.expires) : 'Never'),
      h('td', { class: 'row-actions' },
        h('button', { onclick: async () => { await copyText(shareUrl(s.id)); toast('Link copied', 'success'); } }, 'Copy link'),
        ' ',
        h('a', { class: 'button', href: shareUrl(s.id), target: '_blank', rel: 'noopener' }, 'Open'),
        ' ',
        h('button', {
          class: 'danger',
          onclick: async () => {
            if (!(await confirmDialog('Revoke link', `Revoke the share link for “/${s.path}”?`, 'Revoke', true))) return;
            if (await attempt(() => api('DELETE', `/api/shares/${s.id}`)) !== undefined) showShares();
          },
        }, 'Revoke')))))));
}

/* ================================================================== users */

const PERMS = [['admin', 'Administrator'], ['write', 'Create, upload & edit'], ['delete', 'Delete'], ['share', 'Share links']];

async function showUsers() {
  const list = await attempt(() => api('GET', '/api/users'));
  if (!list) return;
  S.view = 'users';
  const oidc = S.auth?.oidc;
  const gateway = S.auth?.header;
  const sourceName = (u) => (u.source === 'oidc' ? oidc?.name : u.source === 'header' ? 'Sign-in page' : 'Local');
  const c = panel('Users',
    oidc?.admin_url ? h('a', { class: 'button', href: oidc.admin_url, target: '_blank', rel: 'noopener' }, `Open ${oidc.name} admin`) : null,
    S.auth?.local_login ? h('button', { class: 'primary', onclick: () => userForm() }, 'Add user') : null);
  fill(c,
    oidc ? h('div', { class: 'notice' }, h('span', {},
      `Users and their permissions are managed in ${oidc.name}. Give people roles on the File Browser client: `,
      ['user', 'write', 'delete', 'share', 'admin'].map((r, i) => [i ? ', ' : '', h('code', {}, r)]),
      '. Changes apply at their next sign-in. People appear here after signing in once.')) : null,
    gateway ? h('div', { class: 'notice' }, h('span', {},
      'People sign in through the sign-in page in front of File Browser and appear here after their first visit. '
      + 'You can change their folder and permissions here.')) : null,
    h('table', {},
    h('thead', {}, h('tr', {}, h('th', {}, 'Username'), oidc || gateway ? h('th', {}, 'Source') : null, h('th', {}, 'Folder'), h('th', {}, 'Permissions'), h('th', {}))),
    h('tbody', {}, list.map((u) => h('tr', {},
      h('td', {}, u.username, u.id === S.user.id ? h('span', { class: 'dim' }, ' (you)') : null),
      oidc || gateway ? h('td', {}, sourceName(u)) : null,
      h('td', {}, '/' + u.scope),
      h('td', {}, PERMS.some(([k]) => u.perms[k])
        ? PERMS.filter(([k]) => u.perms[k]).map(([k]) => [h('span', { class: 'badge' }, k), ' '])
        : h('span', { class: 'dim' }, 'read only')),
      h('td', { class: 'row-actions' },
        u.source !== 'oidc' ? h('button', { onclick: () => userForm(u) }, 'Edit') : null,
        ' ',
        u.id !== S.user.id ? h('button', {
          class: 'danger',
          title: u.source === 'oidc' ? `Ends their sessions and removes their share links. They can sign in again unless you remove their role in ${oidc?.name}.` : null,
          onclick: async () => {
            const extra = u.source === 'oidc' ? ` They can sign in again unless you also remove their role in ${oidc?.name}.` : '';
            if (!(await confirmDialog('Delete user', `Delete “${u.username}” and their share links? Their files are kept.${extra}`, 'Delete', true))) return;
            if (await attempt(() => api('DELETE', `/api/users/${u.id}`)) !== undefined) showUsers();
          },
        }, 'Delete') : null))))));
}

async function userForm(u) {
  const editing = !!u;
  const username = h('input', { value: u?.username || '', required: true, autofocus: true, autocomplete: 'off' });
  const password = h('input', { type: 'password', autocomplete: 'new-password', required: !editing, placeholder: editing ? 'Leave blank to keep' : 'At least 8 characters' });
  const scope = h('input', { value: u?.scope || '', placeholder: 'Empty means the whole served folder' });
  const boxes = Object.fromEntries(PERMS.map(([k]) => [k, h('input', { type: 'checkbox', checked: editing ? u.perms[k] : k !== 'admin' })]));
  const viaGateway = u?.source === 'header';
  const fields = [
    viaGateway ? null : h('label', {}, 'Username', username),
    viaGateway ? null : h('label', {}, 'Password', password),
    h('label', {}, 'Folder (relative to the served root)', scope),
    h('div', { class: 'perms' }, PERMS.map(([k, l]) => h('label', { class: 'check' }, boxes[k], l))),
  ];
  const ok = await formDialog(editing ? `Edit ${u.username}` : 'Add user', fields, editing ? 'Save' : 'Create', () => {
    const perms = Object.fromEntries(PERMS.map(([k]) => [k, boxes[k].checked]));
    const body = { scope: scope.value.trim(), perms };
    if (!viaGateway) body.username = username.value.trim();
    if (!viaGateway && password.value) body.password = password.value;
    return editing ? api('PUT', `/api/users/${u.id}`, body) : api('POST', '/api/users', body);
  }, 'wide');
  if (ok) {
    toast(editing ? 'User updated' : 'User created', 'success');
    if (editing && u.id === S.user.id) S.user = { ...S.user, ...ok };
    showUsers();
  }
}

async function changePassword() {
  const current = h('input', { type: 'password', autocomplete: 'current-password', required: true, autofocus: true });
  const next = h('input', { type: 'password', autocomplete: 'new-password', required: true });
  const again = h('input', { type: 'password', autocomplete: 'new-password', required: true });
  const ok = await formDialog(`Change password for ${S.user.username}`,
    [h('label', {}, 'Current password', current), h('label', {}, 'New password', next), h('label', {}, 'Repeat new password', again)],
    'Change password',
    async () => {
      if (next.value !== again.value) throw new Error('The new passwords do not match.');
      await api('PUT', '/api/me/password', { current: current.value, new: next.value }, { noAuthRedirect: true });
      // Changing the password ends all sessions; sign in again with the new one.
      const r = await api('POST', '/api/login', { username: S.user.username, password: next.value }, { noAuthRedirect: true });
      S.user = r.user;
      return true;
    });
  if (ok) toast('Password changed', 'success');
}

/* ========================================================== keyboard */

function onGlobalKey(e) {
  if (!S.user || S.view !== 'files' || activePreview || document.querySelector('dialog[open]')) return;
  if (e.target.closest('input, textarea, select')) return;
  const sel = [...S.selected];
  const p = S.user.perms;
  if (e.key === 'Delete' && sel.length && p.delete) { e.preventDefault(); deleteEntries(sel); }
  else if (e.key === 'F2' && sel.length === 1 && p.write) { e.preventDefault(); renameEntry(sel[0]); }
  else if (e.key === 'Escape' && sel.length) { S.selected.clear(); renderFiles(); }
  else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'a') {
    e.preventDefault();
    currentEntries().forEach((x) => S.selected.add(x.path));
    renderFiles();
  } else if (e.key === 'Backspace' && S.path && !S.search) { e.preventDefault(); navigate(parentPath(S.path)); }
  else if (e.key === '/') { e.preventDefault(); S.el.search.focus(); }
}

/* ===================================================== public share page */

async function publicView(id) {
  const ctx = {
    url: (path, inline) => `/api/public/${encodeURIComponent(id)}/download?` + qs(inline ? { path, inline: true } : { path }),
    text: async (path) => {
      const res = await fetch(ctx.url(path, true));
      if (!res.ok) throw new ApiError(res.status, res.statusText);
      return res.text();
    },
    canEdit: () => false,
    openLink: (path) => {
      const hash = hashFor(path);
      if (location.hash === hash) load(); else location.hash = hash;
    },
  };
  let listing = null;
  let rootName = 'Shared folder';

  async function load() {
    const sub = pathFromHash();
    try {
      listing = await api('GET', `/api/public/${encodeURIComponent(id)}?` + qs({ path: sub }), undefined, { noAuthRedirect: true });
    } catch (e) {
      fill($('#root'), h('div', { class: 'login' }, h('div', { class: 'card' },
        h('div', { class: 'logo' }, icon('folder'), 'File Browser'),
        h('p', {}, e.status === 404 ? 'This link is invalid or has expired.' : e.message))));
      return;
    }
    if (!sub) rootName = listing.name;
    if (!listing.is_dir && sub) {
      // A file inside a shared folder: show its folder with the file open.
      const file = listing;
      const dir = parentPath(sub);
      try {
        listing = await api('GET', `/api/public/${encodeURIComponent(id)}?` + qs({ path: dir }), undefined, { noAuthRedirect: true });
      } catch {
        return;
      }
      document.title = `${file.name} · Shared`;
      render(dir);
      const entries = listing.entries;
      openPreview(file, ctx, () => entries, () => {});
      return;
    }
    document.title = `${listing.name} · Shared`;
    render(sub);
  }

  function render(sub) {
    closePreview();
    const header = h('header', { class: 'topbar' }, h('span', { class: 'logo' }, icon('folder'), 'File Browser'), h('span', { class: 'dim' }, 'Shared with you'));
    if (!listing.is_dir) {
      const kind = kindOf(listing);
      const previewable = ['video', 'audio'].includes(kind)
        || (['image', 'pdf', 'text', 'rtf'].includes(kind) && listing.size <= 10 * 1024 * 1024);
      fill($('#root'), header, h('main', { class: 'content share-card card' },
        icon(kind), h('h2', {}, listing.name), h('p', { class: 'dim' }, `${fmtSize(listing.size)} · ${fmtDate(listing.modified)}`),
        h('div', { class: 'actions' },
          previewable ? h('button', { onclick: () => openPreview(listing, ctx, () => [listing], () => {}) }, 'Preview') : null,
          h('a', { class: 'button primary', href: ctx.url('', false), download: listing.name }, 'Download'))));
      return;
    }
    const parts = sub ? sub.split('/') : [];
    const crumbs = [h('a', { href: '#/' }, rootName)];
    parts.forEach((part, i) => {
      crumbs.push(h('span', { class: 'sep' }, '/'));
      crumbs.push(i === parts.length - 1 ? h('span', { class: 'current' }, part) : h('a', { href: hashFor(parts.slice(0, i + 1).join('/')) }, part));
    });
    const entries = listing.entries;
    const rows = entries.map((e) => h('tr', {},
      h('td', { class: 'name' }, h('div', { class: 'name-cell' }, icon(kindOf(e)), h('a', {
        href: opensAsFolder(e) ? hashFor(e.path) : '#',
        onclick: (ev) => { if (!opensAsFolder(e)) { ev.preventDefault(); openPreview(e, ctx, () => entries, () => {}); } },
      }, e.name))),
      h('td', { class: 'size' }, e.is_dir ? '—' : fmtSize(e.size)),
      h('td', { class: 'date' }, fmtDate(e.modified)),
      h('td', { class: 'row-actions' }, h('a', { class: 'button', href: ctx.url(e.path, false), download: '' }, 'Download'))));
    fill($('#root'), header,
      h('div', { class: 'toolbar' }, h('nav', { class: 'crumbs' }, crumbs),
        h('div', { class: 'actions-bar' }, h('a', { class: 'button', href: ctx.url(sub, false), download: '' }, 'Download all'))),
      h('main', { class: 'content' }, entries.length
        ? h('table', { class: 'files' }, h('thead', {}, h('tr', {}, h('th', {}, 'Name'), h('th', {}, 'Size'), h('th', {}, 'Modified'), h('th', {}))), h('tbody', {}, rows))
        : h('div', { class: 'empty' }, 'This folder is empty.')));
  }

  window.addEventListener('hashchange', load);
  load();
}

/* =================================================================== boot */

async function boot() {
  const m = location.pathname.match(/^\/share\/([A-Za-z0-9]+)\/?$/);
  if (m) return publicView(m[1]);
  document.addEventListener('keydown', onGlobalKey);
  window.addEventListener('hashchange', () => { if (S.user) loadPath(pathFromHash()); });
  // A failed single sign-on comes back as ?login_error=…
  const params = new URLSearchParams(location.search);
  const loginError = params.get('login_error');
  if (loginError) history.replaceState(null, '', location.pathname + location.hash);
  const [auth, user] = await Promise.all([
    api('GET', '/api/auth/config', undefined, { noAuthRedirect: true }).catch(() => null),
    api('GET', '/api/me', undefined, { noAuthRedirect: true }).catch(() => null),
  ]);
  S.auth = auth;
  S.user = user;
  if (S.user) {
    renderShell();
    loadPath(pathFromHash());
  } else {
    renderLogin(loginError);
  }
}

boot();
