// Unit tests for the DOM-free parts of frontend/player.js.
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');

require('../../frontend/player.js');
const { Player } = globalThis;

const bytes = (...parts) => {
  const out = [];
  for (const p of parts) {
    if (typeof p === 'string') for (const c of p) out.push(c.charCodeAt(0));
    else if (p instanceof Uint8Array || Array.isArray(p)) out.push(...p);
    else out.push(p);
  }
  return Uint8Array.from(out);
};
const be32 = (n) => [(n >>> 24) & 255, (n >>> 16) & 255, (n >>> 8) & 255, n & 255];
const le32 = (n) => [n & 255, (n >>> 8) & 255, (n >>> 16) & 255, (n >>> 24) & 255];
const synchsafe = (n) => [(n >> 21) & 127, (n >> 14) & 127, (n >> 7) & 127, n & 127];
const utf8 = (s) => [...new TextEncoder().encode(s)];
const utf16le = (s) => { const o = [0xff, 0xfe]; for (const c of s) { const u = c.charCodeAt(0); o.push(u & 255, u >> 8); } return o; };
const JPEG = [0xff, 0xd8, 0xff, 0xe0, 1, 2, 3, 0xff, 0xd9];

test('fmtTime', () => {
  assert.equal(Player.fmtTime(0), '0:00');
  assert.equal(Player.fmtTime(65.9), '1:05');
  assert.equal(Player.fmtTime(3600 + 62), '1:01:02');
  assert.equal(Player.fmtTime(NaN), '0:00');
});

test('SubRip with formatting, positioning tags and Windows line ends', () => {
  const srt = '﻿1\r\n00:00:01,000 --> 00:00:04,500\r\n{\\an8}<i>Hello</i> <font color="red">world</font>\r\nline two\r\n\r\n2\r\n00:01:02,03 --> 00:01:03,000\r\n<script>x</script>Bye\r\n\r\n3\r\nbroken --> line\r\n\r\n';
  assert.deepEqual(Player.parseSubtitles(srt.replace(/^﻿/, '')), [
    { start: 1, end: 4.5, text: '<i>Hello</i> world\nline two' },
    { start: 62.03, end: 63, text: 'xBye' },
  ]);
});

test('WebVTT with header, notes, styles, ids and settings', () => {
  const vtt = 'WEBVTT - title\n\nNOTE a comment\nmore\n\nSTYLE\n::cue { color: red }\n\nintro\n00:01.000 --> 00:02.500 align:start\n<v Bob>Hi <b>there</b>\n\n01:00:00.000 --> 01:00:01.000\nLate\n';
  assert.deepEqual(Player.parseSubtitles(vtt), [
    { start: 1, end: 2.5, text: 'Hi <b>there</b>' },
    { start: 3600, end: 3601, text: 'Late' },
  ]);
});

test('decodeText falls back to Windows-1252', () => {
  assert.equal(Player.decodeText(Uint8Array.from([0xef, 0xbb, 0xbf, 0x63, 0x61, 0x66, 0xc3, 0xa9])), 'café');
  assert.equal(Player.decodeText(Uint8Array.from([0x63, 0x61, 0x66, 0xe9])), 'café');
});

test('subtitle and cover files next to a file', () => {
  const f = (name, is_dir = false) => ({ name, is_dir, path: name });
  const files = [f('Film.mkv'), f('Film.srt'), f('film.en.srt'), f('Film.de.forced.vtt'), f('Film 2.srt'), f('Other.vtt'), f('Film.srt.bak'), f('subs', true),
    f('song.mp3'), f('cover.jpg'), f('song.png'), f('Folder.JPG'), f('random.jpg')];
  const subs = Player.subtitleCandidates('Film.mkv', files);
  assert.deepEqual(subs.map((s) => [s.entry.name, s.lang]).sort(), [['Film.de.forced.vtt', 'de'], ['Film.srt', ''], ['film.en.srt', 'en']]);
  assert.ok(subs.find((s) => s.lang === 'de').label.includes('forced'));
  assert.deepEqual(Player.coverCandidates('song.mp3', files).map((x) => x.name), ['song.png', 'cover.jpg', 'Folder.JPG']);
});

test('ID3v2.3 text frames and cover, with unsynchronisation', () => {
  const frame = (id, data) => bytes(id, be32(data.length), 0, 0, data);
  const body = bytes(
    frame('TIT2', bytes(1, utf16le('Ünïcode Song'), 0, 0)),
    frame('TPE1', bytes(0, 'Artist', 0)),
    frame('TALB', bytes(3, utf8('Album ✓'))),
    frame('APIC', bytes(0, 'image/jpeg', 0, 3, 0, JPEG)),
  );
  // Unsynchronise: insert 0x00 after every 0xFF.
  const un = [];
  for (const b of body) { un.push(b); if (b === 0xff) un.push(0); }
  const tag = bytes('ID3', 3, 0, 0x80, synchsafe(un.length), un, 0xff, 0xfb, 0x90, 0x64);
  const t = Player.readTags(tag);
  assert.equal(t.title, 'Ünïcode Song');
  assert.equal(t.artist, 'Artist');
  assert.equal(t.album, 'Album ✓');
  assert.equal(t.picture.mime, 'image/jpeg');
  assert.deepEqual([...t.picture.data], JPEG);
});

test('ID3v2.4 synchsafe sizes, multiple values; v2.2 PIC; truncated tag asks for more', () => {
  const frame = (id, data) => bytes(id, synchsafe(data.length), 0, 0, data);
  const body = bytes(frame('TIT2', bytes(3, utf8('One'), 0, utf8('Two'))), frame('APIC', bytes(3, 'image/png', 0, 3, utf8('desc'), 0, [137, 80, 78, 71])));
  const v24 = bytes('ID3', 4, 0, 0, synchsafe(body.length), body);
  const t = Player.readTags(v24);
  assert.equal(t.title, 'One / Two');
  assert.deepEqual([...t.picture.data], [137, 80, 78, 71]);
  assert.deepEqual(Player.readTags(v24.subarray(0, 20)), { needBytes: v24.length });

  const f22 = (id, data) => bytes(id, [(data.length >> 16) & 255, (data.length >> 8) & 255, data.length & 255], data);
  const b22 = bytes(f22('TT2', bytes(0, 'Old', 0)), f22('PIC', bytes(0, 'PNG', 3, 0, [1, 2])));
  const t22 = Player.readTags(bytes('ID3', 2, 0, 0, synchsafe(b22.length), b22));
  assert.equal(t22.title, 'Old');
  assert.equal(t22.picture.mime, 'image/png');
});

test('FLAC and Ogg Opus comments', () => {
  const comments = (...kv) => bytes(le32(6), 'vendor', le32(kv.length), ...kv.map((s) => bytes(le32(utf8(s).length), utf8(s))));
  const pic = bytes(be32(3), be32(10), 'image/jpeg', be32(0), be32(1), be32(1), be32(24), be32(0), be32(JPEG.length), JPEG);
  const block = (type, data, last) => bytes((last ? 0x80 : 0) | type, [(data.length >> 16) & 255, (data.length >> 8) & 255, data.length & 255], data);
  const flac = bytes('fLaC', block(0, new Uint8Array(34)), block(4, comments('TITLE=Flac Song', 'artist=Someone', 'ALBUM=Records')), block(6, pic, true));
  const t = Player.readTags(flac);
  assert.deepEqual([t.title, t.artist, t.album, t.picture.mime], ['Flac Song', 'Someone', 'Records', 'image/jpeg']);
  assert.deepEqual([...t.picture.data], JPEG);
  assert.ok(Player.readTags(flac.subarray(0, 60)).needBytes > 60);

  const ogg = bytes('OggS', new Uint8Array(40), 'OpusHead', new Uint8Array(11), 'OggS', new Uint8Array(23), 'OpusTags', comments('TITLE=Opus Song'));
  assert.equal(Player.readTags(ogg).title, 'Opus Song');
  assert.deepEqual(Player.readTags(bytes('RIFF....WAVE')), {});
  assert.doesNotThrow(() => Player.readTags(bytes('ID3', 3, 0, 0, synchsafe(30), 'TIT2', 0xff, 0xff)));
});
