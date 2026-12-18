'use strict';

/*
 * RTF reader, renderer and writer for File Browser.
 *
 * Covers what TextEdit, Word and LibreOffice write for ordinary documents:
 * fonts and character sets, bold/italic/underline/strikethrough, colours,
 * super/subscript, paragraph alignment and indents, lists, links, simple
 * tables, PNG/JPEG pictures and the attachments of Apple .rtfd bundles.
 * Anything else is skipped; `parse` reports it in `lossy` so the editor can
 * warn before saving over it.
 *
 * The input to `parse` is a "byte string": one char per byte (0-255).
 */
(function (global) {
  /* ------------------------------------------------------------ encodings */

  const CHARSET_TO_ENCODING = {
    0: null, 1: null, 2: 'symbol', 77: 'macintosh', 128: 'shift_jis', 129: 'euc-kr', 134: 'gbk',
    136: 'big5', 161: 'windows-1253', 162: 'windows-1254', 163: 'windows-1258', 177: 'windows-1255',
    178: 'windows-1256', 186: 'windows-1257', 204: 'windows-1251', 222: 'windows-874', 238: 'windows-1250',
  };
  const CODEPAGE_TO_ENCODING = {
    437: 'ibm866', 850: 'windows-1252', 874: 'windows-874', 932: 'shift_jis', 936: 'gbk', 949: 'euc-kr',
    950: 'big5', 10000: 'macintosh', 65001: 'utf-8',
  };
  const decoders = new Map();
  function decode(bytes, encoding) {
    if (encoding === 'symbol') return String.fromCharCode(...bytes.map((b) => 0xf000 + b));
    let d = decoders.get(encoding);
    if (!d) {
      try { d = new TextDecoder(encoding); } catch { d = new TextDecoder('windows-1252'); }
      decoders.set(encoding, d);
    }
    return d.decode(new Uint8Array(bytes));
  }

  /* --------------------------------------------------------------- parser */

  const SPECIAL_CHARS = {
    emdash: '\u2014', endash: '\u2013', bullet: '\u2022', lquote: '\u2018', rquote: '\u2019',
    ldblquote: '\u201c', rdblquote: '\u201d', emspace: '\u2003', enspace: '\u2002', qmspace: '\u2005',
    zwj: '\u200d', zwnj: '\u200c', ltrmark: '\u200e', rtlmark: '\u200f',
  };
  /** Destinations whose content is not document text. */
  const SKIP_DESTINATIONS = new Set([
    'stylesheet', 'info', 'listtable', 'listoverridetable', 'pgdsctbl', 'rsidtbl', 'xmlnstbl', 'mmathPr',
    'themedata', 'colorschememapping', 'datastore', 'latentstyles', 'generator', 'nonshppict', 'objdata',
    'pn', 'pnseclvl', 'revtbl', 'filetbl', 'fchars', 'lchars', 'expandedcolortbl', 'listpicture',
    'protusertbl', 'docvar', 'wgrffmtfilter', 'passwordhash',
  ]);
  /** Skipped destinations worth warning about before overwriting the file. */
  const LOSSY_DESTINATIONS = {
    header: 'headers and footers', headerl: 'headers and footers', headerr: 'headers and footers', headerf: 'headers and footers',
    footer: 'headers and footers', footerl: 'headers and footers', footerr: 'headers and footers', footerf: 'headers and footers',
    footnote: 'footnotes', annotation: 'comments', atnid: 'comments', shp: 'drawings', do: 'drawings',
  };
  /** Ignorable (\*) destinations that hold content we want. */
  const PASSTHROUGH = new Set(['shppict', 'fldinst']);

  const newChar = () => ({ b: false, i: false, ul: false, strike: false, fs: 24, f: null, cf: 0, cb: 0, va: null });
  const newPara = () => ({ align: 'left', li: 0, ri: 0, fi: 0, sb: 0, sa: 0, intbl: false });

  function parse(src) {
    const doc = { blocks: [], fonts: {}, colors: [], lossy: new Set() };
    let encoding = 'windows-1252';
    let defaultFont = null;
    let st = { dest: 'rtf', ch: newChar(), para: newPara(), uc: 1, field: null, suppress: false };
    const stack = [];
    let ignorable = false;
    let skipChars = 0;
    let pending = [];
    let pendingEnc = null;
    let runs = [];
    let table = null;
    let row = null;
    let cell = null;
    let fontEntry = null;
    let color = null;
    let pict = null;
    let attachment = null;

    const fontEncoding = () => {
      const f = doc.fonts[st.ch.f ?? defaultFont];
      const cs = f && CHARSET_TO_ENCODING[f.charset];
      return cs || encoding;
    };

    function text(s) {
      switch (st.dest) {
        case 'rtf':
          if (st.suppress || !s) return;
          {
            const last = runs[runs.length - 1];
            const link = st.field?.link ?? null;
            if (last && !last.image && last.link === link && sameChar(last.ch, st.ch)) last.text += s;
            else runs.push({ text: s, ch: { ...st.ch }, link });
          }
          return;
        case 'fonttbl':
          if (fontEntry) fontEntry.name += s;
          return;
        case 'colortbl':
          for (const c of s) if (c === ';') { doc.colors.push(color ? { ...color } : null); color = null; }
          return;
        case 'fldinst':
          if (st.field) st.field.inst += s;
          return;
        case 'pict':
          if (pict) pict.hex += s;
          return;
        case 'nextgraphic':
          if (attachment) attachment.name += s;
          return;
        default:
      }
    }

    function flushBytes() {
      if (!pending.length) return;
      const s = decode(pending, pendingEnc);
      pending = [];
      text(s);
    }

    function byte(b) {
      if (skipChars > 0) { skipChars--; return; }
      if (st.dest === 'pict' || st.dest === 'skip') return;
      const enc = st.dest === 'rtf' ? fontEncoding() : encoding;
      if (pending.length && pendingEnc !== enc) flushBytes();
      pendingEnc = enc;
      pending.push(b);
    }

    function closeTable() {
      if (row) endRow();
      table = null;
    }
    function endRow() {
      if (cell && (cell.paras.length || runs.length)) endCell();
      if (row && row.cells.length) table.rows.push(row);
      row = null;
    }
    function endCell() {
      if (runs.length || !cell.paras.length) cell.paras.push({ para: { ...st.para }, runs });
      runs = [];
      row.cells.push(cell);
      cell = { paras: [] };
    }

    function endPara() {
      flushBytes();
      const block = { type: 'p', para: { ...st.para }, runs };
      runs = [];
      if (st.para.intbl) {
        if (!table) { table = { type: 'table', rows: [] }; doc.blocks.push(table); }
        if (!row) { row = { cells: [] }; cell = { paras: [] }; }
        cell.paras.push(block);
      } else {
        if (table) closeTable();
        doc.blocks.push(block);
      }
    }

    function word(name, param) {
      const p = param;
      const on = p === null || p !== 0;
      if (st.dest === 'skip') return;
      if (ignorable) {
        ignorable = false;
        if (!PASSTHROUGH.has(name) && !['fldinst', 'shppict', 'listtext', 'pntext'].includes(name) && !(name in LOSSY_DESTINATIONS)) {
          st.dest = 'skip';
          return;
        }
      }
      if (SKIP_DESTINATIONS.has(name)) { st.dest = 'skip'; return; }
      if (name in LOSSY_DESTINATIONS) { doc.lossy.add(LOSSY_DESTINATIONS[name]); st.dest = 'skip'; return; }

      // Table definitions and pictures carry many parameters we ignore.
      if (st.dest === 'pict') {
        if (!pict) return;
        if (name === 'pngblip') pict.type = 'png';
        else if (name === 'jpegblip') pict.type = 'jpeg';
        else if (['emfblip', 'wmetafile', 'macpict', 'dibitmap', 'wbitmap', 'pmmetafile'].includes(name)) pict.type = pict.type || 'other';
        else if (name === 'picwgoal') pict.w = p;
        else if (name === 'pichgoal') pict.h = p;
        else if (name === 'picw') pict.pw = p;
        else if (name === 'pich') pict.ph = p;
        else if (name === 'picscalex') pict.sx = p;
        else if (name === 'picscaley') pict.sy = p;
        return;
      }
      if (st.dest === 'nextgraphic') {
        if (name === 'width') attachment.w = p;
        else if (name === 'height') attachment.h = p;
        st.dest = 'nextgraphic-props';
        return;
      }
      if (st.dest === 'nextgraphic-props') {
        if (name === 'width') attachment.w = p;
        else if (name === 'height') attachment.h = p;
        return;
      }
      if (st.dest === 'fonttbl') {
        if (name === 'f') { fontEntry = { id: p, name: '', family: 'nil', charset: 0 }; doc.fonts[p] = fontEntry; }
        else if (name === 'fcharset' && fontEntry) fontEntry.charset = p;
        else if (/^f(nil|roman|swiss|modern|script|decor|tech|bidi)$/.test(name) && fontEntry) fontEntry.family = name.slice(1);
        return;
      }
      if (st.dest === 'colortbl') {
        if (name === 'red' || name === 'green' || name === 'blue') { color ??= { red: 0, green: 0, blue: 0 }; color[name] = p; }
        return;
      }

      switch (name) {
        // Document
        case 'ansi': encoding = 'windows-1252'; break;
        case 'mac': encoding = 'macintosh'; break;
        case 'pc': encoding = 'ibm866'; break;
        case 'pca': encoding = 'windows-1252'; break;
        case 'ansicpg': encoding = CODEPAGE_TO_ENCODING[p] || `windows-${p}`; break;
        case 'deff': defaultFont = p; break;
        case 'uc': st.uc = p ?? 1; break;
        case 'fonttbl': st.dest = 'fonttbl'; break;
        case 'colortbl': st.dest = 'colortbl'; color = null; break;
        // Characters
        case 'plain': st.ch = newChar(); break;
        case 'b': st.ch.b = on; break;
        case 'i': st.ch.i = on; break;
        case 'ul': case 'uld': case 'uldb': case 'uldash': case 'ulw': case 'ulth': case 'ulwave': case 'uldashd': st.ch.ul = on; break;
        case 'ulnone': st.ch.ul = false; break;
        case 'strike': case 'striked': st.ch.strike = on; break;
        case 'super': case 'up': st.ch.va = on ? 'super' : null; break;
        case 'sub': case 'dn': st.ch.va = on ? 'sub' : null; break;
        case 'nosupersub': st.ch.va = null; break;
        case 'f': st.ch.f = p; break;
        case 'fs': st.ch.fs = p || 24; break;
        case 'cf': st.ch.cf = p || 0; break;
        case 'cb': case 'highlight': case 'chcbpat': st.ch.cb = p || 0; break;
        // Paragraphs
        case 'pard': st.para = newPara(); break;
        case 'ql': st.para.align = 'left'; break;
        case 'qc': st.para.align = 'center'; break;
        case 'qr': st.para.align = 'right'; break;
        case 'qj': case 'qd': st.para.align = 'justify'; break;
        case 'li': case 'lin': st.para.li = p || 0; break;
        case 'ri': case 'rin': st.para.ri = p || 0; break;
        case 'fi': st.para.fi = p || 0; break;
        case 'sb': st.para.sb = p || 0; break;
        case 'sa': st.para.sa = p || 0; break;
        case 'intbl': st.para.intbl = true; break;
        case 'par': endPara(); break;
        case 'sect': case 'page': endPara(); break;
        case 'line': flushBytes(); text('\n'); break;
        case 'tab': flushBytes(); text('\t'); break;
        // Tables
        case 'trowd':
          flushBytes();
          doc.lossy.add('table column widths and borders');
          if (!row) { row = { cells: [] }; cell = { paras: [] }; }
          break;
        case 'cell':
          flushBytes();
          if (!table) { table = { type: 'table', rows: [] }; doc.blocks.push(table); }
          if (!row) { row = { cells: [] }; cell = { paras: [] }; }
          endCell();
          break;
        case 'row':
          flushBytes();
          if (table && row) endRow();
          break;
        case 'nestcell': case 'nesttableprops': doc.lossy.add('nested tables'); break;
        // Fields (links)
        case 'field': st.field = { inst: '', link: null }; break;
        case 'fldinst': st.dest = 'fldinst'; break;
        case 'fldrslt': st.dest = 'rtf'; break;
        // Pictures
        case 'pict': st.dest = 'pict'; pict = { hex: '', type: null }; break;
        case 'object': doc.lossy.add('embedded objects'); break;
        case 'NeXTGraphic': st.dest = 'nextgraphic'; attachment = { name: '' }; break;
        default:
          if (name in SPECIAL_CHARS) { flushBytes(); text(SPECIAL_CHARS[name]); }
      }
    }

    function finishPicture() {
      const pc = pict;
      pict = null;
      if (!pc) return;
      if (pc.type !== 'png' && pc.type !== 'jpeg') { doc.lossy.add('pictures in formats other than PNG and JPEG'); return; }
      const hex = pc.hex.replace(/[^0-9a-fA-F]/g, '');
      const bytes = new Uint8Array(hex.length >> 1);
      for (let i = 0; i < bytes.length; i++) bytes[i] = parseInt(hex.substr(i * 2, 2), 16);
      let bin = '';
      for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
      const w = pc.w ? pc.w * (pc.sx || 100) / 100 / 15 : null;
      const h = pc.h ? pc.h * (pc.sy || 100) / 100 / 15 : null;
      runs.push({ image: { src: `data:image/${pc.type};base64,${btoa(bin)}`, w, h } });
    }

    const n = src.length;
    let i = 0;
    while (i < n) {
      const c = src[i];
      if (c === '{') {
        flushBytes();
        skipChars = 0;
        stack.push(st);
        st = { ...st, ch: { ...st.ch }, para: { ...st.para } };
        i++;
      } else if (c === '}') {
        flushBytes();
        skipChars = 0;
        const closing = st;
        st = stack.pop() || st;
        if (closing.dest === 'pict' && st.dest !== 'pict') finishPicture();
        if (closing.dest === 'fldinst' && closing.field) {
          const m = /HYPERLINK\s+(?:\\l\s+)?"([^"]*)"/i.exec(closing.field.inst) || /HYPERLINK\s+(\S+)/i.exec(closing.field.inst);
          closing.field.link = m ? m[1] : null;
        }
        if ((closing.dest === 'nextgraphic' || closing.dest === 'nextgraphic-props') && attachment) {
          const name = attachment.name.trim();
          if (name) runs.push({ image: { attachment: name, w: attachment.w ? attachment.w / 20 : null, h: attachment.h ? attachment.h / 20 : null } });
          attachment = null;
          // The placeholder character after an attachment is not text.
          st.suppress = true;
        }
        if (stack.length === 0 && closing !== st) break;
        i++;
      } else if (c === '\\') {
        const d = src[i + 1];
        if (d === undefined) break;
        if (/[a-zA-Z]/.test(d)) {
          let j = i + 1;
          while (j < n && j - i <= 32 && /[a-zA-Z]/.test(src[j])) j++;
          const name = src.slice(i + 1, j);
          let param = null;
          let k = j;
          if (src[k] === '-' || /[0-9]/.test(src[k] || '')) {
            const neg = src[k] === '-';
            if (neg) k++;
            const startDigits = k;
            while (k < n && /[0-9]/.test(src[k])) k++;
            param = startDigits === k ? null : parseInt(src.slice(startDigits, k), 10) * (neg ? -1 : 1);
          }
          if (src[k] === ' ') k++;
          i = k;
          if (name === 'u' && param !== null) {
            if (skipChars > 0) skipChars = 0;
            flushBytes();
            if (st.dest !== 'skip' && st.dest !== 'pict') text(String.fromCharCode(param < 0 ? param + 65536 : param));
            skipChars = st.uc;
            continue;
          }
          if (name === 'bin') {
            // Raw binary data; only seen in pictures, which we then cannot show.
            i += Math.max(0, param || 0);
            if (pict) pict.type = 'binary';
            continue;
          }
          flushBytes();
          skipChars = 0;
          word(name, param);
        } else if (d === "'") {
          const b = parseInt(src.substr(i + 2, 2), 16);
          i += 4;
          if (!Number.isNaN(b)) byte(b);
        } else {
          i += 2;
          if (skipChars > 0 && d !== '\n' && d !== '\r') { skipChars--; continue; }
          flushBytes();
          if (d === '*') ignorable = true;
          else if (d === '\\' || d === '{' || d === '}') text(d);
          else if (d === '~') text('\u00a0');
          else if (d === '_') text('\u2011');
          else if (d === '-') { /* optional hyphen */ }
          else if (d === '\n' || d === '\r') { if (st.dest !== 'skip') endPara(); }
          else if (d === '|' || d === ':') { /* formula / index chars */ }
        }
      } else if (c === '\r' || c === '\n') {
        i++;
      } else {
        // Plain text runs up to the next special character.
        let j = i;
        while (j < n && src[j] !== '{' && src[j] !== '}' && src[j] !== '\\' && src[j] !== '\r' && src[j] !== '\n') j++;
        for (let k = i; k < j; k++) {
          const code = src.charCodeAt(k);
          if (st.dest === 'pict') { if (pict) pict.hex += src[k]; continue; }
          if (code > 127) { byte(code & 0xff); continue; }
          if (skipChars > 0) { skipChars--; continue; }
          if (pending.length) flushBytes();
          text(src[k]);
        }
        i = j;
      }
    }
    flushBytes();
    if (runs.length) endPara();
    if (table) closeTable();
    // A trailing empty paragraph is just the end of the last line.
    const last = doc.blocks[doc.blocks.length - 1];
    if (last && last.type === 'p' && !last.runs.length && doc.blocks.length > 1) doc.blocks.pop();
    return doc;
  }

  function sameChar(a, b) {
    return a.b === b.b && a.i === b.i && a.ul === b.ul && a.strike === b.strike && a.fs === b.fs && a.f === b.f
      && a.cf === b.cf && a.cb === b.cb && a.va === b.va;
  }

  /* ------------------------------------------------------------- renderer */

  const twipsToPx = (t) => t / 15;
  const SAFE_LINK = /^(https?:|mailto:)/i;
  const GENERIC = { roman: 'serif', swiss: 'sans-serif', modern: 'monospace', script: 'cursive', decor: 'fantasy' };

  function cssFont(font) {
    if (!font) return null;
    // Cocoa writes PostScript names such as "Helvetica-Bold".
    const name = font.name.replace(/;$/, '').trim().replace(/-(Bold|Italic|Oblique|BoldOblique|BoldItalic|Light|Medium|Regular|Roman|Book|Semibold|W\d+)$/i, '').replace(/["\\]/g, '');
    return `${name ? `"${name}", ` : ''}${GENERIC[font.family] || 'sans-serif'}`;
  }
  const cssColor = (c) => (c ? `rgb(${c.red}, ${c.green}, ${c.blue})` : null);

  /**
   * Render a parsed document. Styles are set through the CSSOM, which the
   * app's Content-Security-Policy allows (style attributes are not).
   * `attachmentUrl(name)` resolves .rtfd attachments.
   */
  function render(doc, { attachmentUrl } = {}) {
    const root = document.createElement('div');
    root.className = 'rtf-doc';
    for (const block of doc.blocks) root.append(block.type === 'table' ? renderTable(doc, block, attachmentUrl) : renderPara(doc, block, attachmentUrl));
    if (!root.childNodes.length) root.append(document.createElement('p'));
    return root;
  }

  function renderTable(doc, table, attachmentUrl) {
    const t = document.createElement('table');
    for (const row of table.rows) {
      const tr = t.insertRow();
      for (const cell of row.cells) {
        const td = tr.insertCell();
        for (const p of cell.paras) td.append(renderPara(doc, p, attachmentUrl));
      }
    }
    return t;
  }

  function renderPara(doc, block, attachmentUrl) {
    const p = document.createElement('p');
    const s = block.para;
    if (s.align !== 'left') p.style.textAlign = s.align;
    if (s.li) p.style.marginLeft = `${twipsToPx(s.li)}px`;
    if (s.ri) p.style.marginRight = `${twipsToPx(s.ri)}px`;
    if (s.fi) p.style.textIndent = `${twipsToPx(s.fi)}px`;
    if (s.sb) p.style.marginTop = `${twipsToPx(s.sb)}px`;
    if (s.sa) p.style.marginBottom = `${twipsToPx(s.sa)}px`;
    let firstSize = null;
    for (const run of block.runs) {
      if (run.image) {
        const img = document.createElement('img');
        const src = run.image.src || (attachmentUrl ? attachmentUrl(run.image.attachment) : null);
        if (!src) continue;
        img.src = src;
        img.alt = run.image.attachment || 'image';
        if (run.image.w) img.style.width = `${run.image.w}px`;
        img.loading = 'lazy';
        p.append(img);
        continue;
      }
      firstSize ??= run.ch.fs;
      const span = document.createElement('span');
      const ch = run.ch;
      // Semantic tags rather than styles, so the browser's editing commands
      // (bold, italic, ...) can toggle them.
      let inner = span;
      for (const [on, tag] of [[ch.b, 'b'], [ch.i, 'i'], [ch.ul, 'u'], [ch.strike, 's'], [ch.va === 'super', 'sup'], [ch.va === 'sub', 'sub']]) {
        if (!on) continue;
        const el = document.createElement(tag);
        inner.append(el);
        inner = el;
      }
      span.style.fontSize = `${ch.fs / 2}pt`;
      const font = cssFont(doc.fonts[ch.f]);
      if (font) span.style.fontFamily = font;
      const fg = cssColor(doc.colors[ch.cf]);
      if (fg) span.style.color = fg;
      const bg = ch.cb ? cssColor(doc.colors[ch.cb]) : null;
      if (bg) span.style.backgroundColor = bg;
      const parts = run.text.split('\n');
      parts.forEach((part, idx) => {
        if (idx) inner.append(document.createElement('br'));
        if (part) inner.append(part);
      });
      if (run.link && SAFE_LINK.test(run.link)) {
        const a = document.createElement('a');
        a.href = run.link;
        a.target = '_blank';
        a.rel = 'noopener noreferrer';
        a.append(span);
        p.append(a);
      } else {
        p.append(span);
      }
    }
    if (!p.textContent && !p.querySelector('img')) {
      // Keep empty lines at their font's height.
      if (firstSize) p.style.fontSize = `${firstSize / 2}pt`;
      p.append(document.createElement('br'));
    }
    return p;
  }

  /* --------------------------------------------------------------- writer */

  const BLOCK = new Set(['P', 'DIV', 'LI', 'H1', 'H2', 'H3', 'H4', 'H5', 'H6', 'BLOCKQUOTE', 'PRE', 'SECTION', 'ARTICLE']);

  function escapeText(s) {
    let out = '';
    for (let k = 0; k < s.length; k++) {
      const ch = s[k];
      const code = s.charCodeAt(k);
      if (ch === '\\' || ch === '{' || ch === '}') out += `\\${ch}`;
      else if (ch === '\t') out += '\\tab ';
      else if (ch === '\n') out += '\\line ';
      else if (code === 0xa0) out += '\\~';
      else if (code < 0x20) continue;
      else if (code < 0x80) out += ch;
      else out += `\\u${code > 32767 ? code - 65536 : code}?`;
    }
    return out;
  }

  function parseRgb(css) {
    const m = /rgba?\((\d+),\s*(\d+),\s*(\d+)(?:,\s*([\d.]+))?\)/.exec(css || '');
    if (!m || (m[4] !== undefined && Number(m[4]) === 0)) return null;
    return { red: +m[1], green: +m[2], blue: +m[3] };
  }

  /** Serialise an edited document (the editor element) back to RTF. */
  function serialize(root) {
    const rootStyle = getComputedStyle(root);
    const rootFamily = rootStyle.fontFamily.split(',')[0].trim().replace(/^["']|["']$/g, '');
    const rootColor = rootStyle.color;
    const fonts = [rootFamily || 'Helvetica'];
    const colors = [];
    const fontIndex = (name) => {
      let i = fonts.indexOf(name);
      if (i < 0) { fonts.push(name); i = fonts.length - 1; }
      return i;
    };
    const colorIndex = (c) => {
      const key = `${c.red},${c.green},${c.blue}`;
      let i = colors.indexOf(key);
      if (i < 0) { colors.push(key); i = colors.length - 1; }
      return i + 1;
    };

    // Collect paragraphs as {align, list, cell, rowEnd, runs[]}.
    const paras = [];
    let cur = null;
    const open = (el, extra = {}) => {
      const cs = getComputedStyle(el);
      const align = { center: 'qc', right: 'qr', end: 'qr', justify: 'qj' }[cs.textAlign] || 'ql';
      const tw = (v) => Math.round((parseFloat(v) || 0) * 15);
      const box = el === root || el.tagName === 'LI' || el.tagName === 'TD' ? {}
        : { li: tw(cs.marginLeft), ri: tw(cs.marginRight), fi: tw(cs.textIndent), sb: tw(cs.marginTop), sa: tw(cs.marginBottom) };
      cur = { align, runs: [], ...box, ...extra };
      paras.push(cur);
      return cur;
    };
    const ancestors = (node) => {
      const out = [];
      for (let el = node.parentElement; el && el !== root; el = el.parentElement) out.push(el);
      return out;
    };
    function addText(node) {
      const el = node.parentElement;
      const cs = getComputedStyle(el);
      const up = ancestors(node).map((a) => getComputedStyle(a));
      const decos = up.map((s) => s.textDecorationLine).join(' ');
      const va = up.map((s) => s.verticalAlign).find((v) => v === 'super' || v === 'sub') || null;
      const bg = up.map((s) => parseRgb(s.backgroundColor)).find(Boolean) || null;
      const fg = cs.color !== rootColor ? parseRgb(cs.color) : null;
      const family = cs.fontFamily.split(',')[0].trim().replace(/^["']|["']$/g, '');
      const link = el.closest('a[href]');
      cur.runs.push({
        text: node.data,
        b: parseInt(cs.fontWeight, 10) >= 600,
        i: cs.fontStyle === 'italic' || cs.fontStyle.startsWith('oblique'),
        ul: decos.includes('underline'),
        strike: decos.includes('line-through'),
        va,
        // Superscript text is drawn smaller; take the size from outside it.
        fs: Math.max(2, Math.round(parseFloat(va ? getComputedStyle(el.closest('sup, sub')?.parentElement || el).fontSize : cs.fontSize) * 0.75 * 2)),
        f: fontIndex(family || fonts[0]),
        cf: fg ? colorIndex(fg) : 0,
        cb: bg ? colorIndex(bg) : 0,
        link: link && root.contains(link) ? link.getAttribute('href') : null,
      });
    }
    function walk(node, ctx) {
      for (const child of node.childNodes) {
        if (child.nodeType === Node.TEXT_NODE) {
          if (!child.data) continue;
          if (!cur) open(node, ctx);
          addText(child);
        } else if (child.nodeType !== Node.ELEMENT_NODE) {
          continue;
        } else if (child.tagName === 'BR') {
          // A <br> that ends a block only keeps an empty line open.
          const isLast = !child.nextSibling && child.parentElement !== root && BLOCK.has(child.parentElement.tagName);
          if (!cur) open(node, ctx);
          if (!isLast) cur.runs.push({ text: '\n', b: false, i: false, ul: false, strike: false, va: null, fs: 24, f: 0, cf: 0, cb: 0, link: null });
        } else if (child.tagName === 'IMG') {
          if (!cur) open(node, ctx);
          cur.runs.push({ img: child });
        } else if (child.tagName === 'UL' || child.tagName === 'OL') {
          cur = null;
          let n = 0;
          for (const li of child.children) {
            if (li.tagName !== 'LI') continue;
            n++;
            open(li, { list: child.tagName === 'OL' ? `${n}.` : '\u2022' });
            walk(li, {});
            cur = null;
          }
        } else if (child.tagName === 'TABLE') {
          cur = null;
          for (const tr of child.rows) {
            const cells = [...tr.cells];
            cells.forEach((td, ci) => {
              const before = paras.length;
              walk(td, { cell: true });
              if (paras.length === before) open(td, { cell: true });
              cur = null;
              paras[paras.length - 1].cellEnd = true;
              if (ci === cells.length - 1) paras[paras.length - 1].rowEnd = cells.length;
            });
          }
        } else if (BLOCK.has(child.tagName)) {
          cur = null;
          open(child, ctx);
          walk(child, ctx);
          cur = null;
        } else {
          walk(child, ctx);
        }
      }
    }
    walk(root, {});

    const body = [];
    let rowStarted = false;
    paras.forEach((p, idx) => {
      let s = '';
      if (p.cell && !rowStarted) {
        // Find how many cells this row has to write the row definition.
        let cellsInRow = 0;
        for (let k = idx; k < paras.length; k++) if (paras[k].rowEnd) { cellsInRow = paras[k].rowEnd; break; }
        s += '\\trowd\\trgaph108';
        for (let c = 1; c <= cellsInRow; c++) s += `\\clbrdrt\\brdrs\\clbrdrl\\brdrs\\clbrdrb\\brdrs\\clbrdrr\\brdrs\\cellx${c * 2400}`;
        s += '\n';
        rowStarted = true;
      }
      s += `\\pard${p.cell ? '\\intbl' : ''}\\${p.align}`;
      for (const k of ['li', 'ri', 'fi', 'sb', 'sa']) if (p[k]) s += `\\${k}${p[k]}`;
      // The space ends the last control word; after a group it would be text.
      s += p.list ? `\\fi-360\\li720 {\\listtext ${escapeText(p.list)}\\tab }` : ' ';
      let openLink = null;
      for (const r of p.runs) {
        if (r.img) { s += picture(r.img); continue; }
        if (r.link !== openLink) {
          if (openLink) s += '}}';
          if (r.link) s += `{\\field{\\*\\fldinst{HYPERLINK "${r.link.replace(/["\\{}]/g, '')}"}}{\\fldrslt `;
          openLink = r.link;
        }
        let fmt = `\\f${r.f}\\fs${r.fs}`;
        if (r.b) fmt += '\\b';
        if (r.i) fmt += '\\i';
        if (r.ul) fmt += '\\ul';
        if (r.strike) fmt += '\\strike';
        if (r.va) fmt += `\\${r.va}`;
        if (r.cf) fmt += `\\cf${r.cf}`;
        if (r.cb) fmt += `\\cb${r.cb}`;
        s += `{${fmt} ${escapeText(r.text)}}`;
      }
      if (openLink) s += '}}';
      if (p.cellEnd) {
        s += '\\cell';
        if (p.rowEnd) { s += '\\row'; rowStarted = false; }
      } else if (idx < paras.length - 1) {
        s += '\\par';
      }
      body.push(s);
    });

    const fonttbl = fonts.map((f, i) => `{\\f${i}\\fnil\\fcharset0 ${escapeText(f.replace(/;/g, ''))};}`).join('');
    const colortbl = colors.map((c) => {
      const [r, g, b] = c.split(',');
      return `\\red${r}\\green${g}\\blue${b};`;
    }).join('');
    return `{\\rtf1\\ansi\\ansicpg1252\\deff0\\uc1\n{\\fonttbl${fonttbl}}\n{\\colortbl;${colortbl}}\n`
      + '\\paperw11900\\paperh16840\\margl1440\\margr1440\\vieww11520\\viewh8400\\viewkind0\n'
      + `${body.join('\n')}\n}\n`;
  }

  /** Embed a data: URL picture (PNG or JPEG) as \pict. Others are dropped. */
  function picture(img) {
    const m = /^data:image\/(png|jpeg);base64,(.*)$/.exec(img.getAttribute('src') || '');
    if (!m) return '';
    const bin = atob(m[2]);
    let hex = '';
    for (let k = 0; k < bin.length; k++) {
      hex += bin.charCodeAt(k).toString(16).padStart(2, '0');
      if (k % 64 === 63) hex += '\n';
    }
    const w = Math.round((img.width || img.naturalWidth || 100) * 15);
    const h = Math.round((img.height || img.naturalHeight || 100) * 15);
    return `{\\pict\\${m[1] === 'png' ? 'pngblip' : 'jpegblip'}\\picwgoal${w}\\pichgoal${h}\n${hex}}`;
  }

  /** Bytes to a byte string, as `parse` expects. */
  function bytesToString(buf) {
    const bytes = new Uint8Array(buf);
    let s = '';
    for (let k = 0; k < bytes.length; k += 0x8000) s += String.fromCharCode.apply(null, bytes.subarray(k, k + 0x8000));
    return s;
  }

  global.RTF = { parse, render, serialize, bytesToString };
}(typeof window !== 'undefined' ? window : globalThis));
