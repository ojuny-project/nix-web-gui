// Browser smoke test for the server-modules missing-CLI warning.
const base = process.env.NWG_BASE ?? 'http://127.0.0.1:8899';
const cdp = process.env.NWG_CDP ?? 'http://127.0.0.1:9223';
const username = process.env.NWG_USER ?? 'den';
const password = process.env.NWG_PASSWORD ?? 'secret';

const loginResponse = await fetch(`${base}/api/login`, {
  method: 'POST',
  headers: { 'content-type': 'application/json' },
  body: JSON.stringify({ username, password }),
});
if (!loginResponse.ok) throw new Error(`login failed: ${loginResponse.status}`);
const cookie = loginResponse.headers.get('set-cookie').split(';')[0];
const session = cookie.split('=').slice(1).join('=');

const target = await fetch(`${cdp}/json/new?about:blank`, { method: 'PUT' }).then((response) => response.json());
const socket = new WebSocket(target.webSocketDebuggerUrl);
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
if (!(await waitFor('document.body.innerText.includes("Server modules") && !document.body.innerText.includes("Loading widget")'))) {
  throw new Error('the page did not finish loading');
}

const body = await evaluate('document.body.innerText');
for (const text of ['Server modules', 'Installed modules', 'Available modules', 'Configuration']) {
  if (!body.includes(text)) {
    console.error(body.slice(0, 2000));
    throw new Error(`missing panel region without the CLI: ${text}`);
  }
}
const warning = await evaluate('document.querySelector(\'[data-state="missing-cli"]\')?.textContent ?? ""');
if (!warning.includes('server-modules') || !warning.includes('ojuny-server-modules')) {
  throw new Error(`the missing CLI warning is incomplete: ${warning}`);
}
const disabled = await evaluate(`(() => {
  const buttons = [...document.querySelectorAll('[data-region="installed"] button')];
  return buttons.length > 0 && buttons.every((button) => button.disabled);
})()`);
if (!disabled) throw new Error('the installed page actions are not disabled without the CLI');
const catalogueText = await evaluate('document.querySelector(\'[data-region="catalogue"]\')?.textContent ?? ""');
if (!catalogueText.includes('catalogue is unavailable')) {
  throw new Error('the catalogue does not show the unavailable state');
}
if (errors.length) throw new Error(`browser errors: ${errors.join('\n')}`);
console.log('server-modules missing CLI smoke passed');
socket.close();
