// Unit tests for frontend/rtf.js. Run with: node --test tests/frontend/
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

require('../../frontend/rtf.js');
const { RTF } = globalThis;

const fixture = (name) => RTF.bytesToString(fs.readFileSync(path.join(__dirname, 'fixtures', name)));
const textOf = (block) => block.runs.map((r) => (r.image ? '[img]' : r.text)).join('');
const paras = (doc) => doc.blocks.filter((b) => b.type === 'p');

test('TextEdit document: text, styles, encodings', () => {
  const doc = RTF.parse(fixture('textedit.rtf'));
  const ps = paras(doc);
  assert.equal(textOf(ps[0]), 'Meeting notes');
  assert.equal(ps[0].para.align, 'center');
  assert.equal(ps[0].runs[0].ch.b, true);
  assert.equal(ps[0].runs[0].ch.fs, 36);

  const body = ps[1];
  assert.equal(textOf(body), 'Plain, bold, italic, underlined, struck, and red. Café naïve € \u{1F600}.');
  const run = (t) => body.runs.find((r) => r.text === t);
  assert.equal(run('bold').ch.b, true);
  assert.equal(run('italic').ch.i, true);
  assert.equal(run('underlined').ch.ul, true);
  assert.equal(run('struck').ch.strike, true);
  assert.deepEqual(doc.colors[run('red').ch.cf], { red: 251, green: 0, blue: 7 });
  assert.equal(doc.colors[0], null, 'index 0 is the automatic colour');

  assert.equal(textOf(ps[2]), '\t\u2022\tFirst item');
  assert.equal(ps[2].para.li, 720);
  assert.equal(ps[2].para.fi, -720);
  assert.equal(textOf(ps[3]), '\t\u2022\tSecond item');

  const links = ps[4].runs.filter((r) => r.link);
  assert.deepEqual(links.map((r) => [r.text, r.link]), [['example', 'https://example.com/'], ['bad', 'javascript:alert(1)']]);
  assert.equal(textOf(ps[5]), '', 'empty line kept');
  assert.equal(textOf(ps[6]), '日本語', 'Shift-JIS font charset decoded');
  assert.equal(doc.fonts[2].name.replace(';', '').trim(), 'HiraginoSans-W3');
  assert.equal(doc.lossy.size, 0);
});

test('Word document: fallbacks, tables, pictures, skipped parts', () => {
  const doc = RTF.parse(fixture('word.rtf'));
  const ps = paras(doc);
  assert.equal(textOf(ps[0]), 'Justified ü ber with fallback. Привет');
  assert.equal(ps[0].para.align, 'justify');
  assert.ok(!doc.blocks.some((b) => b.type === 'p' && textOf(b).includes('Page header')), 'header skipped');
  assert.ok(!JSON.stringify(doc.blocks).includes('Normal;'), 'stylesheet skipped');

  const table = doc.blocks.find((b) => b.type === 'table');
  assert.ok(table);
  const cells = table.rows.map((r) => r.cells.map((c) => c.paras.map(textOf).join('|')));
  assert.deepEqual(cells, [['A1', 'B1'], ['A2', 'B2|second line']]);

  const pic = ps.find((p) => p.runs.some((r) => r.image));
  const imgs = pic.runs.filter((r) => r.image);
  assert.equal(imgs.length, 1, 'shppict shown once, nonshppict skipped');
  assert.match(imgs[0].image.src, /^data:image\/png;base64,iVBORw0KGgo/);
  assert.equal(imgs[0].image.w, 10);
  assert.equal(pic.runs.find((r) => r.text === '2').ch.va, 'super');
  assert.equal(pic.runs.find((r) => r.text === 'x').ch.va, 'sub');
  assert.ok(ps.some((p) => textOf(p) === 'Fallback text'), 'object result shown');
  assert.deepEqual([...doc.lossy].sort(), ['embedded objects', 'headers and footers', 'table column widths and borders']);
});

test('rtfd attachments and their placeholder character', () => {
  const src = '{\\rtf1\\ansi\\ansicpg1252{\\fonttbl\\f0\\fswiss Helvetica;}\\f0 Before\\\n{{\\NeXTGraphic Screen Shot 2024.png \\width2560 \\height1440 \\appleattachmentpadding0 \\appleembedtype0 \\appleaqc\n}\xac}\\\nAfter}';
  const doc = RTF.parse(src);
  const ps = paras(doc);
  assert.deepEqual(ps.map(textOf), ['Before', '[img]', 'After']);
  assert.deepEqual(ps[1].runs[0].image, { attachment: 'Screen Shot 2024.png', w: 128, h: 72 });
});

test('escapes, special characters and malformed input', () => {
  const doc = RTF.parse('{\\rtf1 a\\{b\\}c\\\\d\\~e\\emdash f\\tab g\\line h\\uc2\\u233 XYi}');
  assert.equal(textOf(paras(doc)[0]), 'a{b}c\\d\u00a0e\u2014f\tg\nhéi');
  // Unterminated or garbage input must not throw or hang.
  for (const bad of ['', '{', '{\\rtf1', '{\\rtf1 {{{ x', '}}}', '{\\rtf1 \\\'zz \\u \\bin99999 x}', '{\\rtf1{\\pict\\pngblip zz}}']) {
    assert.doesNotThrow(() => RTF.parse(bad), bad);
  }
});

test('mac and code page encodings', () => {
  const mac = RTF.parse("{\\rtf1\\mac \\'8e\\'9a}");
  assert.equal(textOf(paras(mac)[0]), 'éö');
  const cyr = RTF.parse("{\\rtf1\\ansi\\ansicpg1251 \\'cf\\'f0\\'e8}");
  assert.equal(textOf(paras(cyr)[0]), 'При');
});

test('list markers written by the editor read back without stray spaces', () => {
  const doc = RTF.parse('{\\rtf1\\ansi\n\\pard\\ql\\fi-360\\li720 {\\listtext \\u8226?\\tab }{\\f0\\fs24 alpha}\\par\n\\pard\\ql {\\f0\\fs24 after}}');
  assert.deepEqual(paras(doc).map(textOf), ['•\talpha', 'after']);
  assert.equal(paras(doc)[0].para.li, 720);
});
