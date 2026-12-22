// INVENTORY: ui.16.4
// INVENTORY: ui.22.3
// INVENTORY: ui.24.3
// INVENTORY: controls.13.1
// INVENTORY: controls.13.3
// INVENTORY: controls.14.1
// INVENTORY: checks.4.4
// INVENTORY: checks.4.5
// INVENTORY: checks.4.6
// INVENTORY: checks.4.7
// INVENTORY: checks.4.8
// INVENTORY: checks.4.9
// Manual browser smoke test for the settings shell.
//
// Start a dev server and a headless chromium with remote debugging:
//   NIX_WEB_GUI_SKIP_METADATA=1 ./result/bin/nix-web-gui serve \
//     --dev-auth --dev-password secret --flake <fixture> --page Accounts ...
//   chromium --headless=new --no-sandbox --remote-debugging-port=9223 ...
// Then run:
//   node tests/ui-smoke.mjs
//
// The fixture must declare users, keybinds, bar, and a text option.
import { existsSync, readFileSync } from 'node:fs';

const base = process.env.NWG_BASE ?? 'http://127.0.0.1:8899';
const cdp = process.env.NWG_CDP ?? 'http://127.0.0.1:9223';
const fixture = process.env.NWG_FIXTURE ?? '';
const username = process.env.NWG_USER ?? 'den';
const password = process.env.NWG_PASSWORD ?? 'secret';

const loginResponse = await fetch(`${base}/api/login`, {
  method: 'POST',
  headers: { 'content-type': 'application/json' },
  body: JSON.stringify({ username, password }),
});
if (!loginResponse.ok) throw new Error(`login failed: ${loginResponse.status}`);
const login = await loginResponse.json();
const cookie = loginResponse.headers.get('set-cookie').split(';')[0];
const session = cookie.split('=').slice(1).join('=');

const target = await fetch(`${cdp}/json/new?about:blank`, { method: 'PUT' }).then((response) => response.json());
const socket = new WebSocket(target.webSocketDebuggerUrl);
await new Promise((resolve) => { socket.onopen = resolve; });

let nextId = 0;
const pending = new Map();
const errors = [];
let dialogPrompt = null;
socket.onmessage = (event) => {
  const message = JSON.parse(event.data);
  if (message.id && pending.has(message.id)) {
    pending.get(message.id)(message);
    pending.delete(message.id);
    return;
  }
  if (message.method === 'Page.javascriptDialogOpening') {
    const params = { accept: true };
    if (dialogPrompt != null) params.promptText = dialogPrompt;
    send('Page.handleJavaScriptDialog', params);
    dialogPrompt = null;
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
const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
async function evaluate(expression) {
  const result = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
  if (result.result?.exceptionDetails) {
    const detail = result.result.exceptionDetails.exception?.description ?? result.result.exceptionDetails.text;
    throw new Error(detail);
  }
  return result.result?.result?.value;
}
async function waitFor(expression, timeout = 60000) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    if (await evaluate(expression)) return true;
    await delay(200);
  }
  return false;
}
async function settle(ms) {
  let previous = null;
  let stable = 0;
  const deadline = Date.now() + 60000;
  while (Date.now() < deadline) {
    const current = await evaluate('document.body.innerText');
    if (previous !== null && current === previous && !current.includes('Loading widget')) {
      stable += 200;
      if (stable >= 400) break;
    } else {
      stable = 0;
      previous = current;
    }
    await delay(200);
  }
  await delay(ms);
}

await send('Runtime.enable');
await send('Page.enable');
await send('Network.enable');
await send('Network.setCacheDisabled', { cacheDisabled: true });
const origin = new URL(base).origin;
await send('Network.setCookie', {
  name: 'nix_web_gui_session',
  value: session,
  url: `${origin}/`,
  path: '/',
  httpOnly: true,
  sameSite: 'Strict',
});
await send('Page.navigate', { url: `${origin}/` });
if (!(await waitFor('document.body.innerText.includes("Users") && !document.body.innerText.includes("Loading widget")'))) {
  throw new Error('the page did not finish loading');
}

const body = await evaluate(
  'document.body.innerText + "\\n" + [...document.querySelectorAll("input,textarea,select")].map((input) => input.value).join("\\n")',
);
for (const item of ['Users', 'alice', 'Add row', 'Add bind', 'Reload', 'Left widgets', 'Add monitor', '1920x1080', 'Add widget', 'Hostname']) {
  if (!body.includes(item)) {
    console.error(body.slice(0, 1500));
    throw new Error(`missing text: ${item}`);
  }
}
for (const item of [
  'Internal mounts only',
  'Add mount',
  'Automount all',
  'Add tmpfs',
  'Add bind mount',
  'Mount location',
  'Drive name',
  'Drive UUID',
  'Options',
  'Unpartitioned drives',
  'Modify',
]) {
  if (!body.includes(item)) {
    console.error(body.slice(0, 1500));
    throw new Error(`missing mounts text: ${item}`);
  }
}
const mountPlaceholder = await evaluate(`(() => {
  const panel = document.querySelector('.mounts-panel');
  return Boolean(panel?.querySelector('input[placeholder="/mnt/<drive>"]'));
})()`);
if (!mountPlaceholder) {
  throw new Error('the mounts add row is missing the /mnt/<drive> placeholder');
}
if (!(await waitFor(`Boolean([...document.querySelectorAll('.mount-table tbody tr')].find((item) => item.textContent.includes('/mnt/data')))`))) {
  throw new Error('the fixture mount row is missing');
}
const mountRowFound = await evaluate(`(() => {
  const row = [...document.querySelectorAll('.mount-table tbody tr')]
    .find((item) => item.textContent.includes('/mnt/data'));
  if (!row) return false;
  [...row.querySelectorAll('button')]
    .find((button) => button.textContent.trim() === 'Edit')?.click();
  return true;
})()`);
if (!mountRowFound) throw new Error('the fixture mount row is missing');
await settle(400);
const mountDialog = await evaluate(`(() => {
  const modal = document.querySelector('.modal[aria-label="Mount"]');
  if (!modal) return { error: 'mount dialog missing' };
  const fields = [...modal.querySelectorAll('.field')].map((field) => {
    const input = field.querySelector('input, select');
    return {
      label: field.querySelector('span')?.textContent.trim() ?? '',
      value: input?.value ?? '',
      readonly: input?.readOnly ?? false,
    };
  });
  return { fields };
})()`);
if (mountDialog.error) throw new Error(mountDialog.error);
const deviceField = mountDialog.fields.find((field) => field.label === 'Device');
const filesystemField = mountDialog.fields.find((field) => field.label === 'Filesystem');
if (!deviceField?.readonly || !deviceField.value.includes('/dev/disk/by-uuid/')) {
  throw new Error(`the dialog Device field is not the detected device: ${JSON.stringify(deviceField)}`);
}
if (!filesystemField?.readonly || filesystemField.value !== 'ext4') {
  throw new Error(`the dialog Filesystem field is not read-only: ${JSON.stringify(filesystemField)}`);
}
if (mountDialog.fields.some((field) => field.label === 'fsType' || field.label === 'Filesystem type')) {
  throw new Error('the mount dialog still offers a typed filesystem entry');
}
await evaluate(`(() => {
  const modal = document.querySelector('.modal[aria-label="Mount"]');
  [...modal.querySelectorAll('button')]
    .find((button) => button.textContent.trim() === 'Cancel')?.click();
})()`);
await settle(200);
const hiddenInitially = await evaluate(
  'document.body.innerText.includes("Conditional value")',
);
if (hiddenInitially) throw new Error('visibleWhen control rendered while false');
await evaluate('document.getElementById("control-services-showExtra").click()');
await settle(500);
const shownAfterToggle = await evaluate(
  'document.body.innerText.includes("Conditional value")',
);

if (!shownAfterToggle) throw new Error('visibleWhen control did not appear');

const themeRowsBefore = await evaluate('document.querySelectorAll(".theme-row").length');
if (themeRowsBefore < 1) throw new Error('theme picker rendered no rows');
await evaluate(`(() => {
  const input = document.querySelector('.theme-picker input[type="search"]');
  if (!input) throw new Error('theme search missing');
  input.focus();
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
  setter.call(input, 'catppuccin');
  input.dispatchEvent(new Event('input', { bubbles: true }));
})()`);
await settle(400);
const themeRowsFiltered = await evaluate('document.querySelectorAll(".theme-row").length');
if (!(themeRowsFiltered > 0 && themeRowsFiltered < themeRowsBefore)) {
  throw new Error(`theme search did not filter (${themeRowsFiltered}/${themeRowsBefore})`);
}
await evaluate(`(() => {
  const input = document.querySelector('.theme-picker input[type="search"]');
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
  setter.call(input, '');
  input.dispatchEvent(new Event('input', { bubbles: true }));
})()`);
await settle(300);
const themeGroups = await evaluate('document.querySelectorAll(".theme-group").length');
if (themeGroups < 1) throw new Error('theme groups missing');
const themeRowsOpen = await evaluate('document.querySelectorAll(".theme-row").length');
await evaluate('document.querySelector(".theme-group").click()');
await settle(300);
const themeRowsClosed = await evaluate('document.querySelectorAll(".theme-row").length');
if (themeRowsClosed >= themeRowsOpen) {
  throw new Error(`theme group did not collapse (${themeRowsClosed}/${themeRowsOpen})`);
}
await evaluate(`(() => {
  const button = [...document.querySelectorAll('button')].find(
    (item) => item.textContent.trim() === 'Discard',
  );
  if (!button) throw new Error('Discard button missing');
  button.click();
})()`);
await settle(500);

const cards = await evaluate('document.querySelectorAll(".row-card").length');
const monitorTiles = await evaluate('document.querySelectorAll(".monitor-tile").length');
const gridHandles = await evaluate('document.querySelectorAll(".grid-handle").length');
if (cards < 1) throw new Error(`expected the Users card rows, saw ${cards}`);
if (monitorTiles < 1) throw new Error('expected a monitor canvas tile');
if (gridHandles < 1) throw new Error('expected a grid card handle');

await evaluate(`(() => {
  const row = document.querySelector('.bind-row');
  if (!row) throw new Error('no bind row');
  [...row.querySelectorAll('button')].find((button) => button.textContent.trim() === 'Edit').click();
})()`);
await settle(400);
const bindFields = await evaluate('document.querySelectorAll(".bind-field input").length');
if (bindFields < 2) throw new Error(`expected bind edit fields, saw ${bindFields}`);

const users = `[...document.querySelectorAll('.card-collection')].find((collection) => collection.querySelector('h3')?.textContent.trim() === 'Users')`;
if (!(await evaluate(`Boolean(${users})`))) throw new Error('Users collection missing');

await evaluate(`(${users}).querySelector('button').click()`);
await settle(300);
await evaluate(`(() => {
  const panel = [...document.querySelectorAll('.panel')].find((item) => item.textContent.includes('Add row to Users'));
  const input = panel.querySelector('input');
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(input, 'bob');
  input.dispatchEvent(new Event('input', { bubbles: true }));
  panel.querySelector('button[type=submit]').click();
})()`);
await settle(1200);
let titles = await evaluate('[...document.querySelectorAll(".row-card strong")].map((item) => item.textContent.trim())');
if (!titles.includes('bob')) throw new Error('add row did not create bob');

dialogPrompt = 'carol';
await evaluate(`(() => {
  const card = [...document.querySelectorAll('.row-card')].find((item) => item.querySelector('strong')?.textContent.trim() === 'bob');
  [...card.querySelectorAll('button')].find((button) => button.textContent.trim() === 'Rename').click();
})()`);
await settle(1200);
titles = await evaluate('[...document.querySelectorAll(".row-card strong")].map((item) => item.textContent.trim())');
if (!titles.includes('carol') || titles.includes('bob')) throw new Error('rename failed');

dialogPrompt = null;
await evaluate(`(() => {
  const card = [...document.querySelectorAll('.row-card')].find((item) => item.querySelector('strong')?.textContent.trim() === 'carol');
  [...card.querySelectorAll('button')].find((button) => button.textContent.trim() === 'Remove').click();
})()`);
await settle(1200);
titles = await evaluate('[...document.querySelectorAll(".row-card strong")].map((item) => item.textContent.trim())');
if (titles.includes('carol')) throw new Error('remove failed');

const before = await evaluate('Number(document.querySelector(\'input[id$="-xPos"]\')?.value ?? 0)');
await evaluate(`(() => {
  const tile = document.querySelector('.monitor-tile');
  const rect = tile.getBoundingClientRect();
  const x = rect.x + rect.width / 2;
  const y = rect.y + rect.height / 2;
  const event = (type, clientX) => new PointerEvent(type, { bubbles: true, clientX, clientY: y, pointerId: 1, pointerType: 'mouse', button: 0, buttons: type === 'pointerup' ? 0 : 1 });
  tile.dispatchEvent(event('pointerdown', x));
  tile.dispatchEvent(event('pointermove', x + 30));
  tile.dispatchEvent(event('pointerup', x + 30));
})()`);
await settle(600);
const after = await evaluate('Number(document.querySelector(\'input[id$="-xPos"]\')?.value ?? 0)');
if (!(after > before)) throw new Error(`monitor drag did not update xPos: ${before} -> ${after}`);
const gridBefore = await evaluate('Number(document.querySelector(\'input[id$="-col"]\')?.value ?? 0)');
await evaluate(`(() => {
  const handle = document.querySelector('.grid-handle');
  const rect = handle.getBoundingClientRect();
  const event = (type, clientX) => new PointerEvent(type, { bubbles: true, clientX, clientY: rect.y, pointerId: 2, pointerType: 'mouse', button: 0, buttons: type === 'pointerup' ? 0 : 1 });
  handle.dispatchEvent(event('pointerdown', rect.x));
  handle.dispatchEvent(event('pointermove', rect.x + 120));
  handle.dispatchEvent(event('pointerup', rect.x + 120));
})()`);
await settle(600);
const gridAfter = await evaluate('Number(document.querySelector(\'input[id$="-col"]\')?.value ?? 0)');
if (!(gridAfter > gridBefore)) throw new Error(`grid drag did not update col: ${gridBefore} -> ${gridAfter}`);

await evaluate(`(() => {
  const card = [...document.querySelectorAll('.row-card')]
    .find((item) => item.querySelector('strong')?.textContent.trim() === 'dave');
  if (!card) throw new Error('the dave card is missing');
  [...card.querySelectorAll('button')]
    .find((button) => button.textContent.trim() === 'Set password')?.click();
})()`);
await settle(400);
const passwordPanel = await evaluate(`(() => {
  const panel = [...document.querySelectorAll('.panel')]
    .find((item) => item.querySelector('h2')?.textContent.trim() === 'Set password');
  if (!panel) return { error: 'password panel missing' };
  const inputs = [...panel.querySelectorAll('input')];
  return {
    types: inputs.map((input) => input.type),
    labels: [...panel.querySelectorAll('label span')].map((item) => item.textContent.trim()),
  };
})()`);
if (passwordPanel.error) throw new Error(passwordPanel.error);
if (
  passwordPanel.types.length !== 2 ||
  passwordPanel.types.some((type) => type !== 'password')
) {
  throw new Error(`password inputs are not masked: ${JSON.stringify(passwordPanel)}`);
}
await evaluate(`(() => {
  const panel = [...document.querySelectorAll('.panel')]
    .find((item) => item.querySelector('h2')?.textContent.trim() === 'Set password');
  const inputs = [...panel.querySelectorAll('input[type="password"]')];
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
  setter.call(inputs[0], 'nix-web-gui-check');
  inputs[0].dispatchEvent(new Event('input', { bubbles: true }));
  setter.call(inputs[1], 'nix-web-gui-check');
  inputs[1].dispatchEvent(new Event('input', { bubbles: true }));
  panel.querySelector('button[type=submit]').click();
})()`);
await settle(3000);
const passwordStatus = await evaluate('document.querySelector(".bottombar .left")?.textContent ?? ""');
if (!passwordStatus.includes('Password hash staged')) {
  throw new Error(`password hash was not staged: ${passwordStatus}`);
}
await clickText('Diff');
await settle(600);
const passwordDiff = await evaluate('document.querySelector("pre.diff")?.textContent ?? ""');
const addedHashLine = passwordDiff
  .split('\n')
  .find((line) => line.startsWith('+ ') && /^\+ "\$/.test(line));
if (!addedHashLine) {
  throw new Error(`the staged password hash is not a quoted string: ${passwordDiff.slice(0, 500)}`);
}

async function clickText(text) {
  await evaluate(`(() => {
    const button = [...document.querySelectorAll('button')]
      .find((item) => item.textContent.trim() === ${JSON.stringify(text)});
    if (!button) throw new Error('button not found: ' + ${JSON.stringify(text)});
    button.click();
  })()`);
}

async function setInput(id, value) {
  await evaluate(`(() => {
    const input = document.getElementById(${JSON.stringify(id)});
    if (!input) throw new Error('input not found: ' + ${JSON.stringify(id)});
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    setter.call(input, ${JSON.stringify(value)});
    input.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
}

await setInput('control-networking-hostName', 'nixos-check');
await setInput('control-services-applyTarget', 'after');
await settle(600);

await clickText('Diff');
await settle(600);
const diffText = await evaluate('document.querySelector("pre.diff")?.textContent ?? ""');
if (!diffText.includes('nixos-check')) throw new Error('diff did not show the staged hostname');

const mediaItem = await evaluate(`(() => {
  const item = [...document.querySelectorAll('.media-item')]
    .find((candidate) => candidate.querySelector('.media-name')?.textContent.trim() === 'one.png');
  if (!item) return false;
  item.click();
  return true;
})()`);
if (!mediaItem) throw new Error('media picker did not list one.png');
await settle(400);
const background = await evaluate('document.getElementById("control-services-background")?.value ?? ""');
if (!background.includes('one.png')) throw new Error(`media selection did not change the value: ${background}`);

await clickText('Save');
await settle(2500);
const savedStatus = await evaluate('document.querySelector(".bottombar .left")?.textContent ?? ""');
if (!savedStatus.includes('Saved')) throw new Error(`save did not finish: ${savedStatus}`);
if (fixture) {
  const saved = readFileSync(`${fixture}/modules/system.nix`, 'utf8');
  if (!saved.includes('nixos-check')) throw new Error('save did not write the hostname');
  const hashLines = saved
    .split('\n')
    .filter((line) => line.trim().startsWith('hashedPassword'));
  if (hashLines.length < 2) {
    throw new Error(`expected a password hash for alice and dave: ${saved}`);
  }
  if (hashLines.some((line) => !/hashedPassword = "\$/.test(line))) {
    throw new Error(`a saved password hash is not quoted: ${hashLines.join(' | ')}`);
  }
  if (saved.includes('hashedPassword = null')) {
    throw new Error('the null password field was not replaced');
  }
  if (hashLines.every((line) => line.includes('$y$fixture'))) {
    throw new Error('the saved password hash was not regenerated');
  }
  if (!existsSync(`${fixture}/applied.txt`)) throw new Error('the apply command did not run');
}

await clickText('Add option');
await settle(800);
await evaluate(`(() => {
  const panel = [...document.querySelectorAll('.panel')]
    .find((item) => item.querySelector('h2')?.textContent.trim() === 'Add option');
  if (!panel) throw new Error('add option panel missing');
  const inputs = panel.querySelectorAll('input');
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
  setter.call(inputs[0], 'services.added');
  inputs[0].dispatchEvent(new Event('input', { bubbles: true }));
  setter.call(inputs[1], 'Added option');
  inputs[1].dispatchEvent(new Event('input', { bubbles: true }));
  setter.call(inputs[2], '"added"');
  inputs[2].dispatchEvent(new Event('input', { bubbles: true }));
  panel.querySelector('button[type=submit]').click();
})()`);
await settle(1500);
const addedBody = await evaluate('document.body.innerText');
if (!addedBody.includes('Added option')) throw new Error('add option did not create a control');

await clickText('Add file');
await settle(800);
if (fixture) {
  await evaluate(`(() => {
    const panel = [...document.querySelectorAll('.panel')]
      .find((item) => item.querySelector('h2')?.textContent.trim() === 'Add file');
    if (!panel) throw new Error('add file panel missing');
    const inputs = [...panel.querySelectorAll('input')].filter(
      (input) => input.type !== 'file',
    );
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    setter.call(inputs[0], ${JSON.stringify(`${fixture}/modules/extra.nix`)});
    inputs[0].dispatchEvent(new Event('input', { bubbles: true }));
    setter.call(inputs[1], 'flake.modules.nixos.extra');
    inputs[1].dispatchEvent(new Event('input', { bubbles: true }));
    panel.querySelector('button[type=submit]').click();
  })()`);
  await settle(1500);
  if (!existsSync(`${fixture}/modules/extra.nix`)) throw new Error('add file did not create the module');
}

await setInput('control-networking-hostName', 'nixos-rebuilt');
await settle(400);
const switchLayout = await evaluate(`(() => {
  const control = document.querySelector('.field .switch');
  if (!control) return { error: 'switch missing' };
  const field = control.closest('.field');
  const label = field.querySelector('.field-label');
  const box = control.closest('.field-control') ?? control;
  const labelBox = label.getBoundingClientRect();
  const controlBox = box.getBoundingClientRect();
  const fieldBox = field.getBoundingClientRect();
  return {
    overlap: !(
      controlBox.left >= labelBox.right ||
      controlBox.right <= labelBox.left ||
      controlBox.bottom <= labelBox.top ||
      controlBox.top >= labelBox.bottom
    ),
    inside: controlBox.left >= fieldBox.left && controlBox.right <= fieldBox.right + 1,
    width: controlBox.width,
    height: controlBox.height,
  };
})()`);
if (
  switchLayout.error ||
  switchLayout.overlap ||
  !switchLayout.inside ||
  switchLayout.width < 1 ||
  switchLayout.height < 1
) {
  throw new Error(`switch layout is wrong: ${JSON.stringify(switchLayout)}`);
}

await clickText('Save & rebuild');
await settle(5000);
const terminalText = await evaluate(`(() => {
  const terminal = window.__nwgTerminal;
  if (!terminal) return '';
  const buffer = terminal.buffer.active;
  let out = '';
  for (let index = 0; index < buffer.length; index += 1) {
    out += buffer.getLine(index).translateToString(true) + " | ";
  }
  return out;
})()`);
if (!terminalText.includes('rebuilt')) {
  throw new Error(`terminal rebuild output missing: ${terminalText.slice(0, 300)}`);
}

const spacePrevented = await evaluate(`(() => {
  const textarea = document.querySelector('.xterm-helper-textarea');
  if (!textarea) throw new Error('the xterm input is missing');
  const event = new KeyboardEvent('keydown', { key: ' ', bubbles: true, cancelable: true });
  textarea.dispatchEvent(event);
  return event.defaultPrevented;
})()`);
if (spacePrevented) throw new Error('the terminal host still swallows space keydown events');

await clickText('Clear');
await settle(300);
const clearedTerminal = await evaluate(`(() => {
  const terminal = window.__nwgTerminal;
  if (!terminal) return { error: 'terminal missing' };
  const buffer = terminal.buffer.active;
  const lines = [];
  for (let index = 0; index < buffer.length; index += 1) {
    lines.push(buffer.getLine(index).translateToString(true));
  }
  return { text: lines.join(' | '), kept: lines.some((line) => line.trim()) };
})()`);
if (clearedTerminal.error) throw new Error(clearedTerminal.error);
if (clearedTerminal.text.includes('rebuilt')) throw new Error('Clear kept the previous lines');
if (!clearedTerminal.kept) throw new Error('Clear removed the prompt line');

await clickText('Settings');
await settle(800);
const configBody = await evaluate('document.body.innerText');
if (!configBody.includes('Environment reload command')) {
  throw new Error('environment reload field is missing from the config panel');
}
if (configBody.includes('Color palettes')) {
  throw new Error('the web theme picker is still present in the config panel');
}
const chrome = await evaluate(`(() => {
  const top = document.querySelector('.topbar')?.innerText ?? '';
  const bottom = document.querySelector('.bottombar')?.innerText ?? '';
  return top + ' ' + bottom;
})()`);
if (/tokyo-night|everforest|nix-settings-gui|color palettes/i.test(chrome)) {
  throw new Error(`theme or engine is printed in the chrome: ${chrome}`);
}

await clickText('Flake Inputs');
await settle(600);
const flakeBody = await evaluate('document.body.innerText');
if (!flakeBody.includes('Add input')) throw new Error('flake inputs view did not open');
if (!flakeBody.includes('Configure') && !flakeBody.includes('Add nixpkgs')) {
  throw new Error('the nixpkgs card is missing its configure action');
}
const flakeActions = await evaluate(
  'document.querySelector(".topbar-actions")?.innerText ?? ""',
);
const rebuildAction =
  flakeActions.includes('Save & rebuild') || flakeActions.includes('Rebuild');
if (!rebuildAction || !flakeActions.includes('Diff')) {
  throw new Error('the file actions disappear off the settings pages');
}

if (errors.length) throw new Error(errors.join('\n'));
console.log(JSON.stringify({ cards, monitorTiles, gridHandles, dragged: true, gridDragged: true, add: true, rename: true, remove: true, diff: true, save: true, media: true, apply: true, addOption: true, addFile: true, rebuild: true, flakeInputs: true, bindFields, visibleWhen: true, terminal: true, terminalInput: true, clear: true }));
socket.close();
