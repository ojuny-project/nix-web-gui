// INVENTORY: editors.1.1
// INVENTORY: editors.1.2
// INVENTORY: editors.1.3
// INVENTORY: editors.1.4
// INVENTORY: editors.2.4
// INVENTORY: flake.5.7
// Browser smoke test for the CodeMirror editor.
//
// Run it through tests/ui-check.sh, which starts the package, chromium and a
// writable fixture copy:
//   tests/ui-check.sh <package> <chromium> <node> <fixture> tests/ui-smoke-editor.mjs
import { readFileSync } from 'node:fs';

const base = process.env.NWG_BASE ?? 'http://127.0.0.1:8899';
const cdp = process.env.NWG_CDP ?? 'http://127.0.0.1:9223';
const fixture = process.env.NWG_FIXTURE ?? '';
const username = process.env.NWG_USER ?? 'den';
const password = process.env.NWG_PASSWORD ?? 'secret';

if (!fixture) throw new Error('NWG_FIXTURE must point at the writable fixture copy');

const loginResponse = await fetch(`${base}/api/login`, {
  method: 'POST',
  headers: { 'content-type': 'application/json' },
  body: JSON.stringify({ username, password }),
});
if (!loginResponse.ok) throw new Error(`login failed: ${loginResponse.status}`);
const login = await loginResponse.json();
const cookie = loginResponse.headers.get('set-cookie').split(';')[0];

async function rpc(method, params) {
  const response = await fetch(`${base}/api/rpc`, {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      'x-csrf-token': login.csrf,
      cookie,
    },
    body: JSON.stringify({ jsonrpc: '2.0', id: 1, method, params }),
  });
  if (!response.ok) throw new Error(`${method} failed: ${response.status}`);
  const body = await response.json();
  if (body.error) throw new Error(`${method}: ${body.error.message}`);
  return body.result;
}

await rpc('session.open', { root: fixture });

const padding = Array.from({ length: 220 }, (_, index) => `# padding ${index}`).join('\n');
const source = `/* @menu
   displayname = "Editor";
   description = "CodeMirror editor fixture";
   order = 10;
*/
{...}:{
/* @option widget = "text"; label = "Hostname"; */
networking.hostName="nixos";
${padding}
}
`;
const target = `${fixture}/modules/system.nix`;
await rpc('file.write', { path: target, text: source });

const page = await fetch(`${cdp}/json/new?about:blank`, { method: 'PUT' }).then((response) => response.json());
const socket = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((resolve) => { socket.onopen = resolve; });

let nextId = 0;
const pending = new Map();
const errors = [];
socket.onmessage = (event) => {
  const message = JSON.parse(event.data);
  if (message.id && pending.has(message.id)) {
    pending.get(message.id)(message);
    pending.delete(message.id);
    return;
  }
  if (message.method === 'Runtime.exceptionThrown') {
    errors.push(message.params.exceptionDetails.exception?.description ?? message.params.exceptionDetails.text ?? 'exception');
  }
  if (message.method === 'Runtime.consoleAPICalled' && message.params.type === 'error') {
    errors.push(message.params.args.map((arg) => arg.value ?? arg.description).join(' '));
  }
};
function send(method, params = {}) {
  return new Promise((resolve) => {
    const id = ++nextId;
    pending.set(id, resolve);
    socket.send(JSON.stringify({ id, method, params }));
  });
}
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
async function evaluate(expression) {
  const result = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
  if (result.result?.exceptionDetails) {
    const detail = result.result.exceptionDetails.exception?.description ?? result.result.exceptionDetails.text;
    throw new Error(detail);
  }
  return result.result?.result?.value;
}
async function waitFor(expression, timeout = 10000) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    if (await evaluate(expression)) return true;
    await sleep(200);
  }
  return false;
}

await send('Runtime.enable');
await send('Page.enable');
await send('Network.enable');
await send('Network.setCacheDisabled', { cacheDisabled: true });
const origin = new URL(base).origin;
await send('Network.setCookie', {
  name: 'nix_web_gui_session',
  value: cookie.split('=').slice(1).join('='),
  url: `${origin}/`,
  path: '/',
  httpOnly: true,
  sameSite: 'Strict',
});
await send('Page.navigate', { url: `${origin}/` });
if (!(await waitFor(`Boolean([...document.querySelectorAll('button')].find((item) => item.textContent.trim() === 'Edit file')) && !document.body.innerText.includes('Loading widget')`, 30000))) {
  throw new Error('the page did not finish loading');
}

await evaluate(`(() => {
  const button = [...document.querySelectorAll('button')]
    .find((item) => item.textContent.trim() === 'Edit file');
  if (!button) throw new Error('Edit file button missing');
  button.click();
})()`);
if (!(await waitFor('Boolean(document.querySelector(".cm-editor"))'))) {
  throw new Error('the CodeMirror editor did not mount');
}
if (!(await waitFor('window.__nwgLspState === "ready"', 20000))) {
  const state = await evaluate('window.__nwgLspState ?? "missing"');
  throw new Error(`the Nix LSP did not initialize: ${state}`);
}

const oldOverlay = await evaluate(`({
  highlight: document.querySelectorAll('.nix-highlight').length,
  code: document.querySelectorAll('.nix-code').length,
  textarea: document.querySelectorAll('.nix-editor-body textarea').length,
})`);
if (oldOverlay.highlight || oldOverlay.code || oldOverlay.textarea) {
  throw new Error(`the old editor overlay is still present: ${JSON.stringify(oldOverlay)}`);
}

const scrollers = await evaluate('document.querySelectorAll(".cm-scroller").length');
if (scrollers !== 1) throw new Error(`expected one .cm-scroller, saw ${scrollers}`);
const overflow = await evaluate('getComputedStyle(document.querySelector(".cm-scroller")).overflowY');
if (overflow !== 'auto' && overflow !== 'scroll') {
  throw new Error(`.cm-scroller does not scroll: overflowY=${overflow}`);
}
const scrollable = await evaluate(`(() => {
  const scroller = document.querySelector('.cm-scroller');
  const before = scroller.scrollTop;
  scroller.scrollTop = 100000;
  const after = scroller.scrollTop;
  return { before, after, scrollHeight: scroller.scrollHeight, clientHeight: scroller.clientHeight };
})()`);
if (!(scrollable.scrollHeight > scrollable.clientHeight) || !(scrollable.after > scrollable.before)) {
  throw new Error(`.cm-scroller did not scroll: ${JSON.stringify(scrollable)}`);
}

const before = await evaluate('window.__nwgEditor.state.doc.toString()');
await evaluate(`(() => {
  const button = [...document.querySelectorAll('button')]
    .find((item) => item.textContent.trim() === 'Format');
  if (!button) throw new Error('Format button missing');
  button.click();
})()`);
const changed = await waitFor(
  `window.__nwgEditor.state.doc.toString() !== ${JSON.stringify(before)}`,
  15000,
);
if (!changed) throw new Error('formatting did not change the document');
const after = await evaluate('window.__nwgEditor.state.doc.toString()');
if (!after.includes('networking.hostName = "nixos";')) {
  throw new Error(`formatting did not apply nixfmt spacing: ${after.slice(0, 200)}`);
}
const written = readFileSync(target, 'utf8');
if (!written.includes('networking.hostName = "nixos";')) {
  throw new Error('file.format did not write the formatted file');
}

const editMarker = '# ctrl-s-marker';
await evaluate(`(() => {
  const view = window.__nwgEditor;
  view.dispatch({ changes: { from: 0, to: 0, insert: ${JSON.stringify(`${editMarker}\n`)} } });
  window.dispatchEvent(new KeyboardEvent('keydown', { key: 's', ctrlKey: true, bubbles: true, cancelable: true }));
})()`);
let savedByShortcut = false;
const saveDeadline = Date.now() + 10000;
while (Date.now() < saveDeadline) {
  if (readFileSync(target, 'utf8').startsWith(editMarker)) {
    savedByShortcut = true;
    break;
  }
  await sleep(100);
}
if (!savedByShortcut) throw new Error('Ctrl+S did not save the editor file');
if (!(await evaluate(`window.__nwgEditor.state.doc.toString().startsWith(${JSON.stringify(editMarker)})`))) {
  throw new Error('Ctrl+S reset the editor content');
}

const diagnostics = await evaluate(`(() => {
  const list = document.querySelector('.diagnostics');
  if (!list) return null;
  return [...list.querySelectorAll('li')].map((item) => item.textContent.trim());
})()`);
if (diagnostics) {
  if (diagnostics.some((message) => !message)) throw new Error('an empty diagnostic was rendered');
}

if (errors.length) throw new Error(errors.join('\n'));
console.log(JSON.stringify({
  codeMirror: true,
  overlayRemoved: true,
  scroller: { overflow, ...scrollable },
  format: true,
  lsp: await evaluate('window.__nwgLspState'),
  diagnostics: diagnostics ?? [],
}));
socket.close();
