'use strict';

/*
 * Video and audio player for File Browser.
 *
 * The parts without a DOM (time formatting, subtitle parsing, tag reading,
 * finding subtitles and covers next to a file) are plain functions so they
 * can be tested in Node; `create` builds the player itself.
 */
(function (global) {
  /* ------------------------------------------------------------ helpers */

  function fmtTime(sec) {
    if (!Number.isFinite(sec) || sec < 0) sec = 0;
    const s = Math.floor(sec % 60);
    const m = Math.floor(sec / 60) % 60;
    const h = Math.floor(sec / 3600);
    const ss = String(s).padStart(2, '0');
    return h ? `${h}:${String(m).padStart(2, '0')}:${ss}` : `${m}:${ss}`;
  }

  const stem = (name) => name.replace(/\.[^.]+$/, '');
  const extOf = (name) => (/\.([^.]+)$/.exec(name)?.[1] || '').toLowerCase();

  /** Text from bytes: UTF-8 if it is valid, otherwise Windows-1252. */
  function decodeText(bytes) {
    try {
      return new TextDecoder('utf-8', { fatal: true }).decode(bytes).replace(/^﻿/, '');
    } catch {
      return new TextDecoder('windows-1252').decode(bytes);
    }
  }

  /* ---------------------------------------------------------- subtitles */

  const TIME = /(?:(\d+):)?(\d{1,2}):(\d{1,2})[.,](\d{1,3})/;
  function parseTime(s) {
    const m = TIME.exec(s);
    if (!m) return NaN;
    return (+(m[1] || 0)) * 3600 + (+m[2]) * 60 + (+m[3]) + (+m[4].padEnd(3, '0')) / 1000;
  }

  /**
   * Parse SubRip (.srt) or WebVTT (.vtt) text into cues {start, end, text}.
   * Formatting other than <b>, <i> and <u> is dropped; the text is later
   * shown by the browser's cue renderer, never as HTML.
   */
  function parseSubtitles(text) {
    const cues = [];
    const blocks = text.replace(/\r\n?/g, '\n').split(/\n{2,}/);
    for (const block of blocks) {
      const lines = block.split('\n').filter((l, i) => i > 0 || l.trim());
      const at = lines.findIndex((l) => l.includes('-->'));
      if (at < 0 || at > 1) continue; // header, NOTE, STYLE, REGION or junk
      const [a, b] = lines[at].split('-->');
      const start = parseTime(a);
      const end = parseTime(b);
      if (!(end > start)) continue;
      const body = lines.slice(at + 1).join('\n')
        .replace(/\{\\[^}]*\}/g, '') // ASS overrides such as {\an8}
        .replace(/<(\/?)([a-z]+)[^>]*>/gi, (m, close, tag) => (/^[biu]$/i.test(tag) ? `<${close}${tag.toLowerCase()}>` : ''))
        .trim();
      if (body) cues.push({ start, end, text: body });
    }
    return cues;
  }

  const SUB_EXT = new Set(['srt', 'vtt']);
  const LANG_NAMES = (() => {
    try { return new Intl.DisplayNames([typeof navigator !== 'undefined' ? navigator.language : 'en'], { type: 'language' }); } catch { return null; }
  })();

  /**
   * Subtitle files that belong to `videoName` among `files`: "Film.srt",
   * "Film.en.srt", "Film.de.forced.vtt" and so on.
   */
  function subtitleCandidates(videoName, files) {
    const base = stem(videoName).toLowerCase();
    const out = [];
    for (const f of files) {
      if (f.is_dir || !SUB_EXT.has(extOf(f.name))) continue;
      const s = stem(f.name);
      if (s.toLowerCase() !== base && !s.toLowerCase().startsWith(`${base}.`)) continue;
      const tags = s.slice(base.length + 1).split('.').filter(Boolean);
      const lang = tags.find((t) => /^[a-z]{2,3}(-[a-z0-9]{2,8})?$/i.test(t)) || '';
      let label = lang ? (LANG_NAMES?.of(lang) || lang) : 'Subtitles';
      const extra = tags.filter((t) => t !== lang);
      if (extra.length) label += ` (${extra.join(', ')})`;
      out.push({ entry: f, lang, label });
    }
    return out.sort((x, y) => x.label.localeCompare(y.label));
  }

  const IMG_EXT = new Set(['jpg', 'jpeg', 'png', 'webp', 'gif']);
  const COVER_NAMES = ['cover', 'folder', 'front', 'album', 'albumart', 'albumartsmall'];

  /** Pictures next to an audio file that are likely its cover, best first. */
  function coverCandidates(audioName, files) {
    const base = stem(audioName).toLowerCase();
    const rank = (f) => {
      const s = stem(f.name).toLowerCase();
      if (s === base) return 0;
      const i = COVER_NAMES.indexOf(s);
      return i < 0 ? -1 : i + 1;
    };
    return files
      .filter((f) => !f.is_dir && IMG_EXT.has(extOf(f.name)) && rank(f) >= 0)
      .sort((x, y) => rank(x) - rank(y));
  }

  /* --------------------------------------------------------------- tags */

  const latin1 = (b) => String.fromCharCode(...b);
  function decodeId3Text(bytes, enc) {
    let s;
    if (enc === 0) s = new TextDecoder('windows-1252').decode(bytes);
    else if (enc === 1) {
      const le = !(bytes[0] === 0xfe && bytes[1] === 0xff);
      s = new TextDecoder(le ? 'utf-16le' : 'utf-16be').decode(bytes);
    } else if (enc === 2) s = new TextDecoder('utf-16be').decode(bytes);
    else s = new TextDecoder('utf-8').decode(bytes);
    return s.replace(/^﻿/, '').replace(/\0+$/, '').split('\0').filter(Boolean).join(' / ');
  }
  /** End of a null-terminated string in `enc` starting at `i`. */
  function strEnd(b, i, enc) {
    if (enc === 1 || enc === 2) {
      for (let k = i; k + 1 < b.length; k += 2) if (b[k] === 0 && b[k + 1] === 0) return k;
      return b.length;
    }
    const k = b.indexOf(0, i);
    return k < 0 ? b.length : k;
  }
  const synchsafe = (b, i) => ((b[i] & 0x7f) << 21) | ((b[i + 1] & 0x7f) << 14) | ((b[i + 2] & 0x7f) << 7) | (b[i + 3] & 0x7f);
  const be32 = (b, i) => ((b[i] << 24) >>> 0) + (b[i + 1] << 16) + (b[i + 2] << 8) + b[i + 3];
  const le32 = (b, i) => (b[i] | (b[i + 1] << 8) | (b[i + 2] << 16)) + b[i + 3] * 0x1000000;
  const unsync = (b) => {
    const out = [];
    for (let i = 0; i < b.length; i++) {
      out.push(b[i]);
      if (b[i] === 0xff && b[i + 1] === 0) i++;
    }
    return Uint8Array.from(out);
  };

  function readId3(b) {
    const major = b[3];
    const flags = b[5];
    const size = synchsafe(b, 6) + 10;
    if (b.length < size) return { needBytes: size };
    let tag = b.subarray(10, size);
    if (major < 4 && flags & 0x80) tag = unsync(tag);
    let i = 0;
    if (flags & 0x40) i = major === 4 ? synchsafe(tag, 0) : be32(tag, 0) + 4;
    const v22 = major === 2;
    const idLen = v22 ? 3 : 4;
    const hdr = v22 ? 6 : 10;
    const out = {};
    const NAMES = { TIT2: 'title', TT2: 'title', TPE1: 'artist', TP1: 'artist', TALB: 'album', TAL: 'album' };
    while (i + hdr <= tag.length) {
      const id = latin1(tag.subarray(i, i + idLen));
      if (!/^[A-Z0-9]+$/.test(id)) break;
      let len = v22 ? (tag[i + 3] << 16) | (tag[i + 4] << 8) | tag[i + 5] : major === 4 ? synchsafe(tag, i + 4) : be32(tag, i + 4);
      const fflags = v22 ? 0 : tag[i + 9];
      let data = tag.subarray(i + hdr, i + hdr + len);
      i += hdr + len;
      if (major === 4 && fflags & 0x02) data = unsync(data);
      if (major === 4 && fflags & 0x01) data = data.subarray(4); // data length indicator
      if (NAMES[id] && data.length > 1) out[NAMES[id]] ??= decodeId3Text(data.subarray(1), data[0]);
      if ((id === 'APIC' || id === 'PIC') && !out.picture && data.length > 4) {
        const enc = data[0];
        let k = 1;
        let mime;
        if (v22) {
          const fmt = latin1(data.subarray(1, 4)).toLowerCase();
          mime = fmt === 'png' ? 'image/png' : 'image/jpeg';
          k = 4;
        } else {
          const e = strEnd(data, 1, 0);
          mime = latin1(data.subarray(1, e)) || 'image/jpeg';
          k = e + 1;
        }
        k += 1; // picture type
        k = strEnd(data, k, enc) + (enc === 1 || enc === 2 ? 2 : 1);
        if (!mime.includes('/')) mime = `image/${mime.toLowerCase() === 'png' ? 'png' : 'jpeg'}`;
        len = data.length - k;
        if (len > 0) out.picture = { mime, data: data.subarray(k) };
      }
    }
    return out;
  }

  function vorbisComments(b, i, out) {
    const vendor = le32(b, i);
    i += 4 + vendor;
    const n = le32(b, i);
    i += 4;
    const NAMES = { TITLE: 'title', ARTIST: 'artist', ALBUM: 'album' };
    for (let k = 0; k < n && i + 4 <= b.length; k++) {
      const len = le32(b, i);
      const s = new TextDecoder('utf-8').decode(b.subarray(i + 4, i + 4 + len));
      i += 4 + len;
      const eq = s.indexOf('=');
      const key = s.slice(0, eq).toUpperCase();
      if (NAMES[key] && !out[NAMES[key]]) out[NAMES[key]] = s.slice(eq + 1);
      if (key === 'METADATA_BLOCK_PICTURE' && !out.picture) {
        try {
          const bin = atob(s.slice(eq + 1));
          out.picture = flacPicture(Uint8Array.from(bin, (c) => c.charCodeAt(0)), 0);
        } catch { /* ignore */ }
      }
    }
  }

  function flacPicture(b, i) {
    i += 4;
    const ml = be32(b, i);
    const mime = latin1(b.subarray(i + 4, i + 4 + ml));
    i += 4 + ml;
    i += 4 + be32(b, i) + 16;
    const len = be32(b, i);
    return { mime: mime || 'image/jpeg', data: b.subarray(i + 4, i + 4 + len) };
  }

  function readFlac(b) {
    const out = {};
    let i = 4;
    for (;;) {
      if (i + 4 > b.length) return out;
      const type = b[i] & 0x7f;
      const last = b[i] & 0x80;
      const len = (b[i + 1] << 16) | (b[i + 2] << 8) | b[i + 3];
      if (i + 4 + len > b.length) {
        // Only worth fetching more for the blocks we read.
        return type === 4 || type === 6 ? { needBytes: i + 4 + len } : out;
      }
      if (type === 4) vorbisComments(b, i + 4, out);
      if (type === 6 && !out.picture) out.picture = flacPicture(b, i + 4);
      i += 4 + len;
      if (last) return out;
    }
  }

  /**
   * Title, artist, album and cover from the start of an audio file: ID3v2
   * (MP3 and others), FLAC, and Ogg Vorbis/Opus comments. Returns
   * {needBytes} when the tags go beyond the bytes given.
   */
  function readTags(b) {
    try {
      if (b[0] === 0x49 && b[1] === 0x44 && b[2] === 0x33) return readId3(b);
      if (latin1(b.subarray(0, 4)) === 'fLaC') return readFlac(b);
      if (latin1(b.subarray(0, 4)) === 'OggS') {
        const head = latin1(b.subarray(0, Math.min(b.length, 65536)));
        for (const magic of ['OpusTags', '\x03vorbis']) {
          const at = head.indexOf(magic);
          if (at >= 0) {
            const out = {};
            vorbisComments(b, at + magic.length, out);
            return out;
          }
        }
      }
    } catch { /* truncated or damaged: show what we have */ }
    return {};
  }

  /** Read at most `limit` bytes of a URL, asking for a range. */
  async function fetchStart(url, limit) {
    const res = await fetch(url, { headers: { Range: `bytes=0-${limit - 1}` }, credentials: 'same-origin' });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const reader = res.body.getReader();
    const chunks = [];
    let got = 0;
    while (got < limit) {
      const { done, value } = await reader.read();
      if (done) break;
      chunks.push(value);
      got += value.length;
    }
    reader.cancel().catch(() => {});
    const out = new Uint8Array(Math.min(got, limit));
    let at = 0;
    for (const c of chunks) {
      const part = c.subarray(0, out.length - at);
      out.set(part, at);
      at += part.length;
      if (at >= out.length) break;
    }
    return out;
  }

  const MAX_TAG_BYTES = 8 * 1024 * 1024;
  async function fetchTags(url) {
    let bytes = await fetchStart(url, 256 * 1024);
    let tags = readTags(bytes);
    if (tags.needBytes && tags.needBytes <= MAX_TAG_BYTES) {
      bytes = await fetchStart(url, tags.needBytes);
      tags = readTags(bytes);
    }
    return tags.needBytes ? {} : tags;
  }

  /* ------------------------------------------------ preferences, resume */

  const PREFS_KEY = 'fb-player';
  const RESUME_KEY = 'fb-player-resume';
  const store = {
    get(k, d) { try { return JSON.parse(localStorage.getItem(k)) ?? d; } catch { return d; } },
    set(k, v) { try { localStorage.setItem(k, JSON.stringify(v)); } catch { /* full or disabled */ } },
  };
  const loadPrefs = () => ({ volume: 1, muted: false, rate: 1, repeat: 'off', captions: true, captionLang: '', ...store.get(PREFS_KEY, {}) });

  /* ----------------------------------------------------------------- UI */

  const ICONS = {
    play: 'M8 5v14l11-7z',
    pause: 'M6 19h4V5H6v14zm8-14v14h4V5h-4z',
    prev: 'M6 6h2v12H6zm3.5 6l8.5 6V6z',
    next: 'M6 18l8.5-6L6 6v12zM16 6v12h2V6h-2z',
    volume: 'M3 9v6h4l5 5V4L7 9H3zm13.5 3c0-1.77-1.02-3.29-2.5-4.03v8.05c1.48-.73 2.5-2.25 2.5-4.02zM14 3.23v2.06c2.89.86 5 3.54 5 6.71s-2.11 5.85-5 6.71v2.06c4.01-.91 7-4.49 7-8.77s-2.99-7.86-7-8.77z',
    volumeLow: 'M3 9v6h4l5 5V4L7 9H3zm13.5 3c0-1.77-1.02-3.29-2.5-4.03v8.05c1.48-.73 2.5-2.25 2.5-4.02z',
    mute: 'M16.5 12c0-1.77-1.02-3.29-2.5-4.03v2.21l2.45 2.45c.03-.2.05-.41.05-.63zm2.5 0c0 .94-.2 1.82-.54 2.64l1.51 1.51C20.63 14.91 21 13.5 21 12c0-4.28-2.99-7.86-7-8.77v2.06c2.89.86 5 3.54 5 6.71zM4.27 3L3 4.27 7.73 9H3v6h4l5 5v-6.73l4.25 4.25c-.67.52-1.42.93-2.25 1.18v2.06c1.38-.31 2.63-.95 3.69-1.81L19.73 21 21 19.73l-9-9L4.27 3zM12 4L9.91 6.09 12 8.18V4z',
    cc: 'M19 4H5c-1.11 0-2 .9-2 2v12c0 1.1.89 2 2 2h14c1.1 0 2-.9 2-2V6c0-1.1-.9-2-2-2zm-8 7H9.5v-.5h-2v3h2V13H11v1c0 .55-.45 1-1 1H7c-.55 0-1-.45-1-1v-4c0-.55.45-1 1-1h3c.55 0 1 .45 1 1v1zm7 0h-1.5v-.5h-2v3h2V13H18v1c0 .55-.45 1-1 1h-3c-.55 0-1-.45-1-1v-4c0-.55.45-1 1-1h3c.55 0 1 .45 1 1v1z',
    repeat: 'M7 7h10v3l4-4-4-4v3H5v6h2V7zm10 10H7v-3l-4 4 4 4v-3h12v-6h-2v4z',
    repeatOne: 'M7 7h10v3l4-4-4-4v3H5v6h2V7zm10 10H7v-3l-4 4 4 4v-3h12v-6h-2v4zm-4-2V9h-1l-2 1v1h1.5v4H13z',
    pip: 'M19 11h-8v6h8v-6zm4 8V4.98C23 3.88 22.1 3 21 3H3c-1.1 0-2 .88-2 1.98V19c0 1.1.9 2 2 2h18c1.1 0 2-.9 2-2zm-2 .02H3V4.97h18v14.05z',
    fullscreen: 'M7 14H5v5h5v-2H7v-3zm-2-4h2V7h3V5H5v5zm12 7h-3v2h5v-5h-2v3zM14 5v2h3v3h2V5h-5z',
    exitFullscreen: 'M5 16h3v3h2v-5H5v2zm3-8H5v2h5V5H8v3zm6 11h2v-3h3v-2h-5v5zm2-11V5h-2v5h5V8h-3z',
    music: 'M12 3v10.55c-.59-.34-1.27-.55-2-.55-2.21 0-4 1.79-4 4s1.79 4 4 4 4-1.79 4-4V7h4V3h-6z',
    keyboard: 'M20 5H4c-1.1 0-1.99.9-1.99 2L2 17c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V7c0-1.1-.9-2-2-2zm-9 3h2v2h-2V8zm0 3h2v2h-2v-2zM8 8h2v2H8V8zm0 3h2v2H8v-2zm-1 2H5v-2h2v2zm0-3H5V8h2v2zm9 7H8v-2h8v2zm0-4h-2v-2h2v2zm0-3h-2V8h2v2zm3 3h-2v-2h2v2zm0-3h-2V8h2v2z',
  };

  function el(tag, cls, ...kids) {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    for (const k of kids.flat(Infinity)) if (k != null) e.append(k);
    return e;
  }
  function svg(name) {
    const s = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    s.setAttribute('viewBox', '0 0 24 24');
    s.setAttribute('aria-hidden', 'true');
    const p = document.createElementNS('http://www.w3.org/2000/svg', 'path');
    p.setAttribute('d', ICONS[name]);
    s.append(p);
    return s;
  }
  function button(iconName, label, onclick) {
    const b = el('button', 'pbtn');
    b.type = 'button';
    b.title = label;
    b.setAttribute('aria-label', label);
    b.append(svg(iconName));
    b.addEventListener('click', onclick);
    return b;
  }
  const setIcon = (b, name) => b.firstChild.firstChild.setAttribute('d', ICONS[name]);

  const SPEEDS = [0.5, 0.75, 1, 1.25, 1.5, 1.75, 2];
  const SHORTCUTS = [
    ['Space / K', 'Play or pause'], ['← / →', 'Back or forward 5 s'], ['J / L', 'Back or forward 10 s'],
    ['↑ / ↓', 'Volume'], ['M', 'Mute'], ['0 – 9', 'Jump to 0 – 90 %'], ['Home / End', 'Start or end'],
    [', / .', 'Frame back or forward (paused)'], ['< / >', 'Slower or faster'], ['Shift+← / Shift+→', 'Previous or next file'],
    ['F', 'Fullscreen'], ['C', 'Subtitles'], ['R', 'Repeat'], ['?', 'This list'],
  ];

  /**
   * Build a player.
   * opts: {
   *   kind: 'video' | 'audio', src, entry: {name, path, size, modified},
   *   downloadUrl, resumeKey,
   *   subtitles: [{label, lang, load: async () => string}],
   *   coverUrl, loadTags: async () => tags,
   *   queue: [entry], neighbour(step, wrap) -> entry|null, select(entry),
   * }
   * Returns {el, media, onKey(event) -> handled, destroy()}.
   */
  function create(opts) {
    const isVideo = opts.kind === 'video';
    const prefs = loadPrefs();
    const savePrefs = () => store.set(PREFS_KEY, prefs);
    const media = document.createElement(isVideo ? 'video' : 'audio');
    media.preload = 'metadata';
    media.playsInline = true;
    media.defaultPlaybackRate = prefs.rate;
    media.volume = Math.min(1, Math.max(0, prefs.volume));
    media.muted = prefs.muted;
    media.loop = prefs.repeat === 'one';
    media.src = opts.src;

    const cleanups = [];
    const on = (target, ev, fn, o) => { target.addEventListener(ev, fn, o); cleanups.push(() => target.removeEventListener(ev, fn, o)); };
    let destroyed = false;

    const root = el('div', `player ${isVideo ? 'player-video' : 'player-audio'} paused`);
    root.setAttribute('role', 'region');
    root.setAttribute('aria-label', `${isVideo ? 'Video' : 'Audio'} player: ${opts.entry.name}`);

    /* controls */
    const playBtn = button('play', 'Play (K)', () => toggle());
    const prevBtn = button('prev', 'Previous (Shift+←)', () => go(-1));
    const nextBtn = button('next', 'Next (Shift+→)', () => go(1));
    const hasQueue = (opts.queue?.length || 0) > 1;
    const timeEl = el('span', 'ptime', '0:00 / 0:00');
    timeEl.setAttribute('aria-live', 'off');

    const played = el('div', 'seek-played');
    const buffered = el('div', 'seek-buffered');
    const thumb = el('div', 'seek-thumb');
    const tip = el('div', 'seek-tip');
    const seek = el('div', 'seek', el('div', 'seek-track', buffered, played), thumb, tip);
    seek.tabIndex = 0;
    seek.setAttribute('role', 'slider');
    seek.setAttribute('aria-label', 'Seek');
    seek.setAttribute('aria-valuemin', '0');

    const muteBtn = button('volume', 'Mute (M)', () => { media.muted = !media.muted; });
    const vol = el('input', 'pvol');
    Object.assign(vol, { type: 'range', min: '0', max: '1', step: '0.05', value: String(media.volume), title: 'Volume' });
    vol.setAttribute('aria-label', 'Volume');
    on(vol, 'input', () => { media.volume = Number(vol.value); media.muted = media.volume === 0; });

    const speedBtn = el('button', 'pbtn ptext', '1×');
    speedBtn.type = 'button';
    speedBtn.title = 'Speed (< and >)';
    speedBtn.setAttribute('aria-haspopup', 'menu');
    on(speedBtn, 'click', () => openMenu(speedBtn, SPEEDS.map((s) => ({
      label: s === 1 ? 'Normal' : `${s}×`, checked: media.playbackRate === s, pick: () => setRate(s),
    }))));

    const repeatBtn = button('repeat', 'Repeat', () => cycleRepeat());
    const ccBtn = opts.subtitles?.length ? button('cc', 'Subtitles (C)', () => {
      if (opts.subtitles.length === 1) toggleCaptions();
      else {
        openMenu(ccBtn, [{ label: 'Off', checked: activeTrack < 0, pick: () => selectTrack(-1) },
          ...opts.subtitles.map((s, i) => ({ label: s.label, checked: activeTrack === i, pick: () => selectTrack(i) }))]);
      }
    }) : null;
    const pipBtn = isVideo && document.pictureInPictureEnabled ? button('pip', 'Picture in picture', () => {
      if (document.pictureInPictureElement) document.exitPictureInPicture().catch(() => {});
      else media.requestPictureInPicture().catch(() => {});
    }) : null;
    const fsBtn = isVideo ? button('fullscreen', 'Fullscreen (F)', () => toggleFullscreen()) : null;
    const helpBtn = button('keyboard', 'Keyboard shortcuts (?)', () => toggleHelp());

    const controls = el('div', 'pcontrols',
      seek,
      el('div', 'prow',
        hasQueue ? prevBtn : null, playBtn, hasQueue ? nextBtn : null,
        el('span', 'pvolume', muteBtn, vol),
        timeEl,
        el('span', 'pspacer'),
        ccBtn, speedBtn, hasQueue ? repeatBtn : null, pipBtn, fsBtn, helpBtn));

    const notice = el('div', 'pnotice hidden');
    notice.setAttribute('role', 'status');
    const spinner = el('div', 'pspinner hidden');
    const help = el('div', 'phelp hidden', el('h3', '', 'Keyboard shortcuts'),
      el('dl', '', SHORTCUTS.map(([k, v]) => [el('dt', '', k), el('dd', '', v)])));

    let stage;
    let coverImg = null;
    let titleEl = null;
    let subEl = null;
    let queueEl = null;
    if (isVideo) {
      const bigPlay = el('button', 'pbig', svg('play'));
      bigPlay.type = 'button';
      bigPlay.setAttribute('aria-label', 'Play');
      on(bigPlay, 'click', () => toggle());
      stage = el('div', 'pstage', media, bigPlay, spinner, notice, help, controls);
      root.append(stage);
      on(media, 'click', () => toggle());
      on(media, 'dblclick', () => toggleFullscreen());
    } else {
      coverImg = el('div', 'pcover', svg('music'));
      titleEl = el('div', 'ptitle', stem(opts.entry.name));
      subEl = el('div', 'psub dim');
      stage = el('div', 'pstage', media, el('div', 'paudio', coverImg, el('div', 'pmeta', titleEl, subEl), spinner, notice, controls), help);
      root.append(stage);
      if (hasQueue) {
        queueEl = el('ol', 'pqueue');
        queueEl.setAttribute('aria-label', 'Playlist');
        for (const q of opts.queue) {
          const b = el('button', '', stem(q.name));
          b.type = 'button';
          on(b, 'click', () => { if (q !== opts.entry) opts.select(q); });
          const li = el('li', q === opts.entry ? 'current' : '', b);
          if (q === opts.entry) b.setAttribute('aria-current', 'true');
          queueEl.append(li);
        }
        root.append(queueEl);
      }
    }

    /* state */
    function toggle() {
      if (media.paused || media.ended) {
        media.play().catch((e) => {
          if (e.name !== 'AbortError' && e.name !== 'NotAllowedError') showError();
        });
      } else media.pause();
    }
    function go(step) {
      const n = opts.neighbour?.(step, prefs.repeat === 'all');
      if (n) opts.select(n);
    }
    function setRate(r) {
      media.playbackRate = r;
      media.defaultPlaybackRate = r;
    }
    function cycleRepeat() {
      prefs.repeat = { off: 'all', all: 'one', one: 'off' }[prefs.repeat] || 'off';
      media.loop = prefs.repeat === 'one';
      savePrefs();
      updateRepeat();
      flash(`Repeat: ${{ off: 'off', all: 'all', one: 'this file' }[prefs.repeat]}`);
    }
    function updateRepeat() {
      setIcon(repeatBtn, prefs.repeat === 'one' ? 'repeatOne' : 'repeat');
      repeatBtn.classList.toggle('on', prefs.repeat !== 'off');
      repeatBtn.setAttribute('aria-pressed', String(prefs.repeat !== 'off'));
      repeatBtn.title = `Repeat: ${{ off: 'off', all: 'all', one: 'this file' }[prefs.repeat]} (R)`;
    }
    function seekBy(d) {
      if (!Number.isFinite(media.duration)) return;
      media.currentTime = Math.min(media.duration, Math.max(0, media.currentTime + d));
      wake();
    }
    function seekFrac(f) {
      if (!Number.isFinite(media.duration)) return;
      media.currentTime = Math.min(1, Math.max(0, f)) * media.duration;
    }
    function toggleFullscreen() {
      if (!isVideo) return;
      if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
      else stage.requestFullscreen?.().catch(() => {});
    }

    /* subtitles */
    let activeTrack = -1;
    const tracks = [];
    async function selectTrack(i) {
      for (const t of tracks) if (t) t.mode = 'disabled';
      activeTrack = i;
      ccBtn?.classList.toggle('on', i >= 0);
      ccBtn?.setAttribute('aria-pressed', String(i >= 0));
      if (i < 0) {
        prefs.captions = false;
        savePrefs();
        return;
      }
      const s = opts.subtitles[i];
      prefs.captions = true;
      prefs.captionLang = s.lang || s.label;
      savePrefs();
      if (!tracks[i]) {
        try {
          const cues = parseSubtitles(await s.load());
          if (destroyed) return;
          const t = media.addTextTrack('subtitles', s.label, s.lang);
          for (const c of cues) t.addCue(new VTTCue(c.start, c.end, c.text));
          tracks[i] = t;
        } catch (e) {
          flash(`Could not load subtitles: ${e.message}`);
          return;
        }
      }
      if (activeTrack === i) tracks[i].mode = 'showing';
    }
    function toggleCaptions() {
      if (!opts.subtitles?.length) return;
      if (activeTrack >= 0) { selectTrack(-1); flash('Subtitles off'); return; }
      const want = prefs.captionLang || (typeof navigator !== 'undefined' ? navigator.language.slice(0, 2) : '');
      let i = opts.subtitles.findIndex((s) => s.lang === want || s.label === want);
      if (i < 0) i = opts.subtitles.findIndex((s) => s.lang && want.startsWith(s.lang.slice(0, 2)));
      selectTrack(i < 0 ? 0 : i);
      flash(`Subtitles: ${opts.subtitles[i < 0 ? 0 : i].label}`);
    }

    /* menus, help, notices */
    let menu = null;
    function closeMenu() {
      menu?.remove();
      menu = null;
    }
    function openMenu(anchor, items) {
      if (menu) { const same = menu.anchor === anchor; closeMenu(); if (same) return; }
      menu = el('div', 'pmenu');
      menu.anchor = anchor;
      menu.setAttribute('role', 'menu');
      for (const it of items) {
        const b = el('button', it.checked ? 'checked' : '', it.label);
        b.type = 'button';
        b.setAttribute('role', 'menuitemradio');
        b.setAttribute('aria-checked', String(!!it.checked));
        b.addEventListener('click', () => { closeMenu(); it.pick(); });
        menu.append(b);
      }
      stage.append(menu);
      const r = anchor.getBoundingClientRect();
      const s = stage.getBoundingClientRect();
      menu.style.right = `${Math.max(4, s.right - r.right)}px`;
      menu.style.bottom = `${Math.max(4, s.bottom - r.top + 6)}px`;
      (menu.querySelector('.checked') || menu.firstChild)?.focus();
    }
    on(document, 'pointerdown', (e) => { if (menu && !menu.contains(e.target) && e.target !== menu.anchor && !menu.anchor.contains(e.target)) closeMenu(); }, true);
    function toggleHelp(force) {
      const show = force ?? help.classList.contains('hidden');
      help.classList.toggle('hidden', !show);
    }
    let noticeTimer = 0;
    function showNotice(text, action) {
      clearTimeout(noticeTimer);
      notice.replaceChildren(el('span', '', text));
      if (action) {
        const b = el('button', '', action.label);
        b.type = 'button';
        b.addEventListener('click', () => { action.run(); notice.classList.add('hidden'); });
        notice.append(b);
      }
      notice.classList.remove('hidden');
      noticeTimer = setTimeout(() => notice.classList.add('hidden'), action ? 8000 : 1500);
    }
    const flash = (text) => showNotice(text);

    function showError() {
      const err = media.error;
      const why = !err ? 'This file could not be played.'
        : err.code === 4 ? "Your browser can't play this file. It may use a format or codec it doesn't support."
          : err.code === 3 ? 'This file seems to be damaged, or uses a codec your browser does not support.'
            : err.code === 2 ? 'The file could not be loaded.' : 'Playback was stopped.';
      root.classList.add('failed');
      const box = el('div', 'perror', el('p', '', why));
      if (opts.downloadUrl) {
        const a = el('a', 'button', 'Download');
        a.href = opts.downloadUrl;
        a.download = opts.entry.name;
        box.append(a);
      }
      stage.append(box);
    }

    /* idle hiding of video controls */
    let idleTimer = 0;
    function wake() {
      root.classList.remove('idle');
      clearTimeout(idleTimer);
      idleTimer = setTimeout(() => {
        if (!media.paused && !menu && !dragging && !controls.matches(':hover')) root.classList.add('idle');
      }, 2500);
    }
    if (isVideo) {
      on(stage, 'pointermove', wake);
      on(stage, 'pointerdown', wake);
    }

    /* seek bar */
    let dragging = false;
    const fracAt = (e) => {
      const r = seek.getBoundingClientRect();
      return Math.min(1, Math.max(0, (e.clientX - r.left) / r.width));
    };
    const drawPosition = (f) => {
      played.style.width = `${f * 100}%`;
      thumb.style.left = `${f * 100}%`;
    };
    on(seek, 'pointerdown', (e) => {
      if (e.button !== 0) return;
      dragging = true;
      seek.setPointerCapture(e.pointerId);
      drawPosition(fracAt(e));
      seekFrac(fracAt(e));
    });
    on(seek, 'pointermove', (e) => {
      const f = fracAt(e);
      if (Number.isFinite(media.duration)) {
        tip.textContent = fmtTime(f * media.duration);
        tip.style.left = `${f * 100}%`;
      }
      if (dragging) {
        drawPosition(f);
        if (media.fastSeek) media.fastSeek(f * media.duration); else seekFrac(f);
      }
    });
    const endDrag = (e) => {
      if (!dragging) return;
      dragging = false;
      seekFrac(fracAt(e));
    };
    on(seek, 'pointerup', endDrag);
    on(seek, 'pointercancel', () => { dragging = false; });

    /* media events */
    function updateTime() {
      const d = media.duration;
      const t = media.currentTime;
      timeEl.textContent = `${fmtTime(t)} / ${Number.isFinite(d) ? fmtTime(d) : '–:––'}`;
      if (!dragging && Number.isFinite(d) && d > 0) drawPosition(t / d);
      seek.setAttribute('aria-valuemax', String(Math.round(d || 0)));
      seek.setAttribute('aria-valuenow', String(Math.round(t)));
      seek.setAttribute('aria-valuetext', `${fmtTime(t)} of ${fmtTime(d)}`);
    }
    function updateBuffered() {
      const d = media.duration;
      const b = media.buffered;
      if (!Number.isFinite(d) || !b.length) return;
      let end = 0;
      for (let i = 0; i < b.length; i++) if (b.start(i) <= media.currentTime + 1) end = Math.max(end, b.end(i));
      buffered.style.width = `${(end / d) * 100}%`;
    }
    function updateVolume() {
      const v = media.muted ? 0 : media.volume;
      vol.value = String(v);
      setIcon(muteBtn, v === 0 ? 'mute' : v < 0.5 ? 'volumeLow' : 'volume');
      muteBtn.title = media.muted ? 'Unmute (M)' : 'Mute (M)';
      prefs.volume = media.volume;
      prefs.muted = media.muted;
      savePrefs();
    }
    on(media, 'play', () => { root.classList.remove('paused'); setIcon(playBtn, 'pause'); playBtn.title = 'Pause (K)'; wake(); });
    on(media, 'pause', () => { root.classList.add('paused'); root.classList.remove('idle'); setIcon(playBtn, 'play'); playBtn.title = 'Play (K)'; saveResume(); });
    on(media, 'timeupdate', () => { updateTime(); updateBuffered(); maybeSaveResume(); positionState(); });
    on(media, 'progress', updateBuffered);
    on(media, 'durationchange', updateTime);
    on(media, 'loadedmetadata', () => { updateTime(); applyResume(); });
    on(media, 'volumechange', updateVolume);
    on(media, 'ratechange', () => {
      speedBtn.textContent = `${media.playbackRate}×`;
      prefs.rate = media.playbackRate;
      savePrefs();
    });
    on(media, 'waiting', () => spinner.classList.remove('hidden'));
    for (const ev of ['playing', 'canplay', 'seeked', 'pause', 'error']) on(media, ev, () => spinner.classList.add('hidden'));
    on(media, 'error', showError);
    on(media, 'ended', () => {
      clearResume();
      const n = opts.neighbour?.(1, prefs.repeat === 'all');
      if (n) opts.select(n);
    });
    on(document, 'fullscreenchange', () => {
      const fs = document.fullscreenElement === stage;
      root.classList.toggle('fullscreen', fs);
      if (fsBtn) { setIcon(fsBtn, fs ? 'exitFullscreen' : 'fullscreen'); fsBtn.title = fs ? 'Exit fullscreen (F)' : 'Fullscreen (F)'; }
    });

    /* resume where you left off */
    const resumeKey = opts.resumeKey || opts.entry.path;
    const RESUME_MIN = 120;
    let lastSave = 0;
    function getResume() {
      const all = store.get(RESUME_KEY, {});
      const r = all[resumeKey];
      return r && r.size === opts.entry.size && r.modified === opts.entry.modified ? r : null;
    }
    function saveResume() {
      const d = media.duration;
      const t = media.currentTime;
      if (!Number.isFinite(d) || d < RESUME_MIN) return;
      if (t < 10 || t > d - 15) { clearResume(); return; }
      const all = store.get(RESUME_KEY, {});
      all[resumeKey] = { t, size: opts.entry.size, modified: opts.entry.modified, at: Date.now() };
      // Keep the 200 most recent.
      const keys = Object.keys(all).sort((a, b) => all[b].at - all[a].at);
      for (const k of keys.slice(200)) delete all[k];
      store.set(RESUME_KEY, all);
    }
    function maybeSaveResume() {
      if (Date.now() - lastSave > 5000) { lastSave = Date.now(); saveResume(); }
    }
    function clearResume() {
      const all = store.get(RESUME_KEY, {});
      if (all[resumeKey]) { delete all[resumeKey]; store.set(RESUME_KEY, all); }
    }
    function applyResume() {
      const r = getResume();
      if (!r || media.duration < RESUME_MIN || r.t > media.duration - 15) return;
      media.currentTime = r.t;
      showNotice(`Resumed at ${fmtTime(r.t)}`, { label: 'Start over', run: () => { media.currentTime = 0; clearResume(); } });
    }

    /* system media controls */
    const ms = typeof navigator !== 'undefined' ? navigator.mediaSession : null;
    let artworkUrl = null;
    function setMetadata(tags = {}) {
      if (!ms || typeof MediaMetadata === 'undefined') return;
      const art = tags.artwork || opts.coverUrl;
      ms.metadata = new MediaMetadata({
        title: tags.title || stem(opts.entry.name),
        artist: tags.artist || '',
        album: tags.album || '',
        artwork: art ? [{ src: art }] : [],
      });
    }
    function positionState() {
      if (!ms?.setPositionState || !Number.isFinite(media.duration)) return;
      try { ms.setPositionState({ duration: media.duration, position: Math.min(media.currentTime, media.duration), playbackRate: media.playbackRate }); } catch { /* ignore */ }
    }
    const MS_ACTIONS = {
      play: () => media.play().catch(() => {}),
      pause: () => media.pause(),
      seekbackward: (d) => seekBy(-(d.seekOffset || 10)),
      seekforward: (d) => seekBy(d.seekOffset || 10),
      seekto: (d) => { media.currentTime = d.seekTime; },
      previoustrack: hasQueue ? () => go(-1) : null,
      nexttrack: hasQueue ? () => go(1) : null,
    };
    if (ms) {
      for (const [a, fn] of Object.entries(MS_ACTIONS)) {
        try { ms.setActionHandler(a, fn); } catch { /* unsupported action */ }
      }
    }
    setMetadata();

    /* audio: cover and tags */
    if (!isVideo) {
      // The picture embedded in the file beats one found in the folder,
      // whichever finishes loading first.
      let shownRank = 0;
      const showCover = (src, rank) => {
        const img = el('img');
        img.alt = '';
        img.src = src;
        img.addEventListener('load', () => {
          if (destroyed || rank < shownRank) return;
          shownRank = rank;
          coverImg.replaceChildren(img);
        });
      };
      if (opts.coverUrl) showCover(opts.coverUrl, 1);
      opts.loadTags?.().then((tags) => {
        if (destroyed || !tags) return;
        if (tags.title) titleEl.textContent = tags.title;
        subEl.textContent = [tags.artist, tags.album].filter(Boolean).join(' · ');
        if (tags.picture?.data?.length && /^image\/(jpeg|png|gif|webp)$/.test(tags.picture.mime)) {
          artworkUrl = URL.createObjectURL(new Blob([tags.picture.data], { type: tags.picture.mime }));
          showCover(artworkUrl, 2);
        }
        setMetadata({ ...tags, artwork: artworkUrl || undefined });
      }).catch(() => {});
    }

    /* initial state */
    speedBtn.textContent = `${prefs.rate}×`;
    updateVolume();
    updateRepeat();
    updateTime();
    if (opts.subtitles?.length && prefs.captions) {
      const want = prefs.captionLang || navigator.language.slice(0, 2);
      const i = opts.subtitles.findIndex((s) => s.lang === want || s.label === want || (s.lang && want.startsWith(s.lang.slice(0, 2))));
      selectTrack(i < 0 ? 0 : i);
    }
    if (opts.autoplay !== false) {
      media.play().catch(() => { /* blocked or failed: the paused state shows a play button */ });
    }

    /* keyboard */
    function onKey(e) {
      if (e.ctrlKey || e.metaKey || e.altKey) return false;
      const k = e.key;
      if (k === 'Escape') {
        if (menu) { closeMenu(); e.preventDefault(); return true; }
        if (!help.classList.contains('hidden')) { toggleHelp(false); e.preventDefault(); return true; }
        return false;
      }
      if (e.target.closest?.('.pmenu')) return false;
      let handled = true;
      if (k === ' ' || k === 'k' || k === 'K') toggle();
      else if (k === 'ArrowLeft' && e.shiftKey) go(-1);
      else if (k === 'ArrowRight' && e.shiftKey) go(1);
      else if (k === 'ArrowLeft') seekBy(-5);
      else if (k === 'ArrowRight') seekBy(5);
      else if (k === 'j' || k === 'J') seekBy(-10);
      else if (k === 'l' || k === 'L') seekBy(10);
      else if (k === 'ArrowUp' || k === 'ArrowDown') {
        media.muted = false;
        media.volume = Math.min(1, Math.max(0, Math.round((media.volume + (k === 'ArrowUp' ? 0.05 : -0.05)) * 100) / 100));
        flash(`Volume ${Math.round(media.volume * 100)} %`);
      } else if (k === 'm' || k === 'M') media.muted = !media.muted;
      else if (k === 'f' || k === 'F') toggleFullscreen();
      else if (k === 'c' || k === 'C') toggleCaptions();
      else if (k === 'r' || k === 'R') { if (hasQueue) cycleRepeat(); else { media.loop = !media.loop; flash(media.loop ? 'Repeat: on' : 'Repeat: off'); } }
      else if (/^[0-9]$/.test(k)) seekFrac(Number(k) / 10);
      else if (k === 'Home') seekFrac(0);
      else if (k === 'End') seekFrac(0.9999);
      else if ((k === ',' || k === '.') && media.paused) seekBy(k === ',' ? -1 / 30 : 1 / 30);
      else if (k === '<' || k === '>') {
        const i = SPEEDS.indexOf(media.playbackRate);
        const next = SPEEDS[Math.min(SPEEDS.length - 1, Math.max(0, (i < 0 ? 2 : i) + (k === '>' ? 1 : -1)))];
        setRate(next);
        flash(`Speed ${next}×`);
      } else if (k === '?') toggleHelp();
      else handled = false;
      if (handled) { e.preventDefault(); if (isVideo) wake(); }
      return handled;
    }

    function destroy() {
      if (destroyed) return;
      saveResume();
      destroyed = true;
      clearTimeout(idleTimer);
      clearTimeout(noticeTimer);
      for (const c of cleanups) c();
      if (document.fullscreenElement === stage) document.exitFullscreen().catch(() => {});
      if (document.pictureInPictureElement === media) document.exitPictureInPicture().catch(() => {});
      media.pause();
      media.removeAttribute('src');
      media.load();
      if (ms) {
        for (const a of Object.keys(MS_ACTIONS)) { try { ms.setActionHandler(a, null); } catch { /* ignore */ } }
        ms.metadata = null;
      }
      if (artworkUrl) URL.revokeObjectURL(artworkUrl);
    }

    return { el: root, media, onKey, destroy };
  }

  global.Player = { create, fmtTime, parseSubtitles, subtitleCandidates, coverCandidates, readTags, fetchTags, decodeText };
}(typeof window !== 'undefined' ? window : globalThis));
