import { test } from 'node:test';
import assert from 'node:assert/strict';
import { slugifyHostname, findHostnameConflict, assignHostnames, entryUrl } from './hostname.ts';

test('slugifyHostname: plain and mixed-case names', () => {
  assert.equal(slugifyHostname('ainative'), 'ainative');
  assert.equal(slugifyHostname('AI Native'), 'ai-native');
  assert.equal(slugifyHostname('My_App v2!'), 'my-app-v2');
});

test('slugifyHostname: collapses and trims separators', () => {
  assert.equal(slugifyHostname('--a--b--'), 'a-b');
});

test('slugifyHostname: names without valid characters have no hostname', () => {
  assert.equal(slugifyHostname('我的專案'), '');
  assert.equal(slugifyHostname('   '), '');
});

test('slugifyHostname: truncates to 63 characters without a trailing dash', () => {
  assert.equal(slugifyHostname('a'.repeat(70)), 'a'.repeat(63));
  const cut = slugifyHostname('a'.repeat(62) + ' b');
  assert.equal(cut, 'a'.repeat(62));
  assert.ok(cut.length <= 63);
});

test('findHostnameConflict: detects the same hostname on another port', () => {
  const prefs = { '3000': { custom_name: 'ainative' }, '4000': {} };
  assert.equal(findHostnameConflict(prefs, '4000', 'AINative'), '3000');
});

test('findHostnameConflict: ignores itself, unnamed ports and empty slugs', () => {
  const prefs = { '3000': { custom_name: 'ainative' } };
  assert.equal(findHostnameConflict(prefs, '3000', 'ainative'), null);
  assert.equal(findHostnameConflict(prefs, '4000', 'other'), null);
  assert.equal(findHostnameConflict(prefs, '4000', '我的專案'), null);
});

test('entryUrl: uses https when the proxy serves 443', () => {
  assert.equal(entryUrl(3000, 'ainative', { running: true, https: true }), 'https://ainative.localhost');
});

test('entryUrl: uses plain http in HTTP-only mode', () => {
  assert.equal(entryUrl(3000, 'ainative', { running: true, https: false }), 'http://ainative.localhost');
});

test('entryUrl: falls back to localhost without a hostname or without the proxy', () => {
  assert.equal(entryUrl(3000, undefined, { running: true, https: true }), 'http://localhost:3000');
  assert.equal(entryUrl(3000, 'ainative', { running: false, https: false }), 'http://localhost:3000');
});

test('assignHostnames: custom name, then project, then port number', () => {
  const entries = [
    { port: 3000, project: 'Gooliya-Javis-HQ' },
    { port: 3001, project: 'ai-native-erp-app-1' },
    { port: 4317, project: '' },
    { port: 5000, project: 'ignored' },
  ];
  const prefs = { '5000': { custom_name: 'ainative' } };
  const map = assignHostnames(entries, prefs);
  assert.equal(map.get(3000), 'gooliya-javis-hq');
  assert.equal(map.get(3001), 'ai-native-erp-app-1');
  assert.equal(map.get(4317), '4317');
  assert.equal(map.get(5000), 'ainative');
});

test('assignHostnames: non-ASCII project falls back to the port number', () => {
  assert.equal(assignHostnames([{ port: 3000, project: '我的專案' }], {}).get(3000), '3000');
});

test('assignHostnames: a stopped custom name keeps its route', () => {
  const map = assignHostnames([], { '4321': { custom_name: 'gooliya.com' } });
  assert.equal(map.get(4321), 'gooliya-com');
});

test('assignHostnames: unnamed stopped ports get no route', () => {
  const map = assignHostnames([], { '4321': { custom_name: null, pinned: true } });
  assert.equal(map.size, 0);
});

test('assignHostnames: same project name → lower port wins, others get a port suffix', () => {
  const entries = [
    { port: 3002, project: 'app' },
    { port: 3000, project: 'app' },
    { port: 3001, project: 'app' },
  ];
  const map = assignHostnames(entries, {});
  assert.equal(map.get(3000), 'app');
  assert.equal(map.get(3001), 'app-3001');
  assert.equal(map.get(3002), 'app-3002');
});

test('assignHostnames: a custom name beats an auto name for the same label', () => {
  const entries = [
    { port: 3000, project: 'app' },
    { port: 9000, project: 'other' },
  ];
  const map = assignHostnames(entries, { '9000': { custom_name: 'app' } });
  assert.equal(map.get(9000), 'app');
  assert.equal(map.get(3000), 'app-3000');
});

test('assignHostnames: duplicate custom names prefer the running, then pinned port', () => {
  const prefs = {
    '4321': { custom_name: 'gooliya.com', pinned: true },
    '4322': { custom_name: 'gooliya.com', pinned: false },
  };
  assert.equal(assignHostnames([], prefs).get(4321), 'gooliya-com');
  assert.equal(assignHostnames([{ port: 4322, project: 'x' }], prefs).get(4322), 'gooliya-com');
  assert.equal(assignHostnames([{ port: 4322, project: 'x' }], prefs).get(4321), 'gooliya-com-4321');
});

test('assignHostnames: suffixed labels stay within 63 characters', () => {
  const long = 'a'.repeat(63);
  const map = assignHostnames([{ port: 3000, project: long }, { port: 3001, project: long }], {});
  assert.equal(map.get(3000), long);
  assert.ok(map.get(3001)!.length <= 63);
  assert.ok(map.get(3001)!.endsWith('-3001'));
});
