// Browser smoke test for the server-modules panel.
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
async function click(selector, text) {
  const clicked = await evaluate(`(() => {
    const items = [...document.querySelectorAll(${JSON.stringify(selector)})];
    const item = ${text ? `items.find((candidate) => candidate.textContent.trim().includes(${JSON.stringify(text)}))` : 'items[0]'};
    if (!item) return false;
    item.click();
    return true;
  })()`);
  if (!clicked) throw new Error(`cannot click ${selector}${text ? ` with ${text}` : ''}`);
}
async function setValue(selector, value) {
  const changed = await evaluate(`(() => {
    const input = document.querySelector(${JSON.stringify(selector)});
    if (!input) return false;
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    setter.call(input, ${JSON.stringify(value)});
    input.dispatchEvent(new Event('input', { bubbles: true }));
    input.dispatchEvent(new Event('change', { bubbles: true }));
    return true;
  })()`);
  if (!changed) throw new Error(`cannot set ${selector}`);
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
for (const text of ['Server modules', 'Installed modules', 'Available modules', 'Preview', 'Configuration']) {
  if (!body.includes(text)) {
    console.error(body.slice(0, 2000));
    throw new Error(`missing panel region: ${text}`);
  }
}
const regionOrder = ['Installed modules', 'Available modules', 'Configuration'].map((text) => body.indexOf(text));
if (!(regionOrder[0] < regionOrder[1] && regionOrder[1] < regionOrder[2])) {
  throw new Error(`the panel regions are out of order: ${JSON.stringify(regionOrder)}`);
}

if (!(await waitFor(`Boolean(document.querySelector('[data-repository="acme-modules"]')) && document.querySelectorAll('[data-module]').length > 0`))) {
  throw new Error('the catalogue did not load');
}
const moduleListScroll = await evaluate(`(() => {
  const list = document.querySelector('[data-region="catalogue"] [data-region="module-list"]');
  if (!list) return null;
  const style = getComputedStyle(list);
  return {
    overflowY: style.overflowY,
    maxHeight: style.maxHeight,
    scrollHeight: list.scrollHeight,
    clientHeight: list.clientHeight,
  };
})()`);
if (!moduleListScroll) throw new Error('the available module scrollbox is missing');
if (moduleListScroll.overflowY !== 'auto' || moduleListScroll.maxHeight === 'none') {
  throw new Error(`the available module list is not a bounded scrollbox: ${JSON.stringify(moduleListScroll)}`);
}
const canonicalChecked = await evaluate(`(() => {
  const row = document.querySelector('[data-repository="ojuny-server-modules"]');
  return Boolean(row?.querySelector('input[type="checkbox"]')?.checked);
})()`);
if (!canonicalChecked) throw new Error('the canonical repository is not enabled');

const lockedWarning = await evaluate(`(() => {
  const row = document.querySelector('[data-repository="acme-modules"]');
  return row?.textContent.includes('declared URL differs') ?? false;
})()`);
if (!lockedWarning) {
  console.error(
    await evaluate('[...document.querySelectorAll("[data-repository]")].map((row) => row.textContent)'),
  );
  throw new Error('the declared and locked URL warning is missing');
}

await setValue('[data-region="catalogue"] input[type="search"]', 'nginx');
await settle(300);
let moduleCount = await evaluate('document.querySelectorAll("[data-module]").length');
if (moduleCount !== 1) throw new Error(`the catalogue filter kept ${moduleCount} rows`);
await setValue('[data-region="catalogue"] input[type="search"]', '');
await settle(300);

await click('[data-module="ojuny-server-modules:nextcloud"] .module-select');
await settle(1000);
const nextcloudPreview = await evaluate(`(() => {
  const preview = document.querySelector('[data-region="preview"]');
  return {
    text: preview?.textContent ?? '',
    tabs: [...preview.querySelectorAll('[role="tab"]')].map((tab) => tab.textContent.trim()),
  };
})()`);
for (const text of ['Cloud storage', 'Backend version', 'Source repository', 'abcdef1234567890']) {
  if (!nextcloudPreview.text.includes(text)) {
    throw new Error(`the preview is missing ${text}: ${nextcloudPreview.text}`);
  }
}
for (const label of ['Source', 'Generated', 'Rendered']) {
  if (!nextcloudPreview.tabs.includes(label)) {
    throw new Error(`service preview tabs are incomplete: ${JSON.stringify(nextcloudPreview.tabs)}`);
  }
}
if (nextcloudPreview.tabs.indexOf('Source') > nextcloudPreview.tabs.indexOf('Generated')
  || nextcloudPreview.tabs.indexOf('Generated') > nextcloudPreview.tabs.indexOf('Rendered')) {
  throw new Error(`service preview tabs are out of order: ${JSON.stringify(nextcloudPreview.tabs)}`);
}
const nextcloudService = await evaluate(`(() => {
  const row = document.querySelector('[data-region="preview"] [data-service]');
  if (!row) return null;
  return {
    text: row.textContent ?? '',
    url: row.getAttribute('data-url') ?? '',
    auth: row.getAttribute('data-auth') ?? '',
    expose: row.getAttribute('data-expose') ?? '',
  };
})()`);
if (!nextcloudService) throw new Error('the proxy service information is missing');
if (nextcloudService.url !== 'http://cloud.home.example.test') {
  throw new Error(`the proxy service URL has the wrong port suffix: ${nextcloudService.url}`);
}
for (const text of ['Web UI', 'http://cloud.home.example.test', 'Integrated authentication', 'Works through the reverse proxy']) {
  if (!nextcloudService.text.includes(text)) {
    throw new Error(`the proxy service is missing ${text}: ${nextcloudService.text}`);
  }
}
await click('[data-region="preview"] [role="tab"]', 'Generated');
await settle(300);
const generatedContent = await evaluate('document.querySelector(".preview-content")?.textContent ?? ""');
if (!generatedContent.includes('server-nextcloud')) {
  throw new Error('the generated page tab did not show the generated Nix text');
}
await click('[data-region="preview"] [role="tab"]', 'Rendered');
await settle(300);
const renderedPreview = await evaluate(`(() => {
  const root = document.querySelector('[data-region="preview"] [data-tab="rendered"]');
  if (!root) return { missing: true };
  const preview = root.querySelector('.server-module-preview');
  const inputs = [...root.querySelectorAll('input, select, textarea')];
  return {
    missing: false,
    preview: Boolean(preview),
    controls: [...root.querySelectorAll('[data-control-path]')].map((control) => ({
      path: control.getAttribute('data-control-path'),
      widget: control.getAttribute('data-widget'),
    })),
    text: root.textContent ?? '',
    readOnly: inputs.every((input) => input.disabled),
  };
})()`);
if (renderedPreview.missing || !renderedPreview.preview) {
  throw new Error('the rendered tab did not render the control preview');
}
if (!renderedPreview.controls.length) {
  throw new Error(`the rendered tab did not render any controls: ${renderedPreview.text}`);
}
if (!renderedPreview.controls.some((control) => control.widget === 'switch')) {
  throw new Error(`the rendered tab did not use the switch widget: ${JSON.stringify(renderedPreview.controls)}`);
}
if (!renderedPreview.text.includes('Enable nextcloud') || !renderedPreview.text.includes('Service')) {
  throw new Error(`the rendered tab did not show the control label and group: ${renderedPreview.text}`);
}
if (!renderedPreview.readOnly) {
  throw new Error('the rendered preview controls are not read-only');
}

await click('[data-module="ojuny-server-modules:databases"] .module-select');
await settle(700);
const databaseService = await evaluate(`(() => {
  const row = document.querySelector('[data-region="preview"] [data-service]');
  if (!row) return null;
  return {
    text: row.textContent ?? '',
    url: row.getAttribute('data-url') ?? '',
  };
})()`);
if (!databaseService) throw new Error('the local service information is missing');
if (databaseService.url !== '') {
  throw new Error(`the local service should not have a URL: ${databaseService.url}`);
}
for (const text of ['PostgreSQL', 'No authentication', 'Local only', 'No hostname is assigned']) {
  if (!databaseService.text.includes(text)) {
    throw new Error(`the local service is missing ${text}: ${databaseService.text}`);
  }
}

await click('[data-module="ojuny-server-modules:media"] .module-select');
await settle(1000);
const metaPreview = await evaluate(`(() => {
  const preview = document.querySelector('[data-region="preview"]');
  return {
    tabs: [...preview.querySelectorAll('[role="tab"]')].map((tab) => tab.textContent.trim()),
    members: [...preview.querySelectorAll('[data-meta-member]')].map((member) => ({
      reference: member.getAttribute('data-meta-member'),
      resolved: member.getAttribute('data-resolved'),
      installed: member.getAttribute('data-installed'),
      text: member.textContent ?? '',
      services: [...member.querySelectorAll('[data-service]')].map((row) => ({
        text: row.textContent ?? '',
        url: row.getAttribute('data-url') ?? '',
        auth: row.getAttribute('data-auth') ?? '',
        expose: row.getAttribute('data-expose') ?? '',
      })),
    })),
    text: preview.textContent ?? '',
  };
})()`);
if (metaPreview.tabs.length) {
  throw new Error(`the meta preview must not render per-member tabs: ${JSON.stringify(metaPreview.tabs)}`);
}
if (metaPreview.members.length !== 2) {
  throw new Error(`the meta preview lists ${metaPreview.members.length} members`);
}
const metaStack = metaPreview.members.find((member) => member.reference === 'media-stack')
  ?? metaPreview.members.find((member) => member.reference === 'ojuny-server-modules:media-stack');
const metaMovies = metaPreview.members.find((member) => member.reference === 'media-movies')
  ?? metaPreview.members.find((member) => member.reference === 'ojuny-server-modules:media-movies');
if (!metaStack || !metaMovies) {
  throw new Error(`the meta preview is missing a member reference: ${JSON.stringify(metaPreview.members)}`);
}
if (metaStack.resolved !== 'true' || metaMovies.resolved !== 'true') {
  throw new Error('the meta preview did not resolve both catalogue members');
}
for (const text of ['Media stack', 'Media download and index services.', 'ojuny-server-modules:media-stack', 'Not installed', 'qBittorrent Web UI', 'http://qbittorrent.home.example.test', 'Prowlarr', 'http://prowlarr.home.example.test', 'Separate authentication']) {
  if (!metaStack.text.includes(text)) {
    throw new Error(`the meta media-stack member is missing ${text}: ${metaStack.text}`);
  }
}
for (const text of ['Media movies', 'Movie library service.', 'ojuny-server-modules:media-movies', 'Not installed', 'Jellyfin Web UI', 'http://media.home.example.test:8096', 'Shared authentication', 'Requires a port-forward for TCP port 8096', 'Jellyfin discovery', 'No authentication', 'Requires a port-forward for UDP port 7359']) {
  if (!metaMovies.text.includes(text)) {
    throw new Error(`the meta media-movies member is missing ${text}: ${metaMovies.text}`);
  }
}
if (metaStack.services.length !== 2 || metaMovies.services.length !== 2) {
  throw new Error('the meta preview did not list all member services');
}
if (metaMovies.services[0].url !== 'http://media.home.example.test:8096') {
  throw new Error(`the direct service URL is wrong: ${metaMovies.services[0].url}`);
}
if (metaMovies.services[1].url !== '') {
  throw new Error(`the hostname-less UDP service should not have a URL: ${metaMovies.services[1].url}`);
}

await click('[data-module="ojuny-server-modules:nginx"] .module-select');
await settle(1000);
const nginxPlaceholder = await evaluate(`(() => {
  const row = document.querySelector('[data-region="preview"] [data-service]');
  return row ? { text: row.textContent ?? '', url: row.getAttribute('data-url') ?? '' } : null;
})()`);
if (!nginxPlaceholder) throw new Error('the reusable service information is missing');
if (!nginxPlaceholder.url.includes('http://<instance>.home.example.test')) {
  throw new Error(`the reusable service placeholder URL is missing: ${nginxPlaceholder.url}`);
}
if (!nginxPlaceholder.text.includes('Enter an instance name')) {
  throw new Error(`the reusable service placeholder note is missing: ${nginxPlaceholder.text}`);
}
const instanceInput = '[data-region="preview"] .instance input';
const installDisabledBefore = await evaluate(`(() => {
  const row = document.querySelector('[data-module="ojuny-server-modules:nginx"]');
  return [...row.querySelectorAll('button')].find((button) => button.textContent.trim() === 'Install')?.disabled ?? null;
})()`);
if (installDisabledBefore !== true) {
  throw new Error('the reusable module allows install without an instance');
}
await setValue(instanceInput, 'docs');
await settle(1200);
const nginxServiceUrl = await evaluate('document.querySelector(\'[data-region="preview"] [data-service] [data-service-url]\')?.textContent ?? ""');
if (!nginxServiceUrl.includes('http://docs.home.example.test')) {
  throw new Error(`the reusable service URL did not use the instance: ${nginxServiceUrl}`);
}
const installDisabledAfter = await evaluate(`(() => {
  const row = document.querySelector('[data-module="ojuny-server-modules:nginx"]');
  return [...row.querySelectorAll('button')].find((button) => button.textContent.trim() === 'Install')?.disabled ?? null;
})()`);
if (installDisabledAfter !== false) {
  throw new Error('the reusable module stays blocked after an instance is set');
}

await click('[data-module="ojuny-server-modules:nginx"] button', 'Install');
await settle(300);
const installConfirm = await evaluate('document.querySelector(\'[data-region="confirm"]\')?.textContent ?? ""');
const installConfirmVisible = await evaluate(`(() => {
  const panel = document.querySelector('[data-region="confirm"]');
  if (!panel) return null;
  const rect = panel.getBoundingClientRect();
  const style = getComputedStyle(panel);
  return {
    position: style.position,
    top: rect.top,
    bottom: rect.bottom,
    viewportHeight: window.innerHeight,
  };
})()`);
if (!installConfirmVisible) throw new Error('the install confirmation dialog is missing');
if (
  installConfirmVisible.top >= installConfirmVisible.viewportHeight
  || installConfirmVisible.bottom <= 0
) {
  throw new Error(`the install confirmation is outside the viewport: ${JSON.stringify(installConfirmVisible)}`);
}
for (const text of ['modules/00-modules/server-nginx_docs.nix', 'overwritten', 'docs']) {
  if (!installConfirm.includes(text) && !(text === 'overwritten' && installConfirm.includes('written'))) {
    throw new Error(`the install confirmation is missing ${text}: ${installConfirm}`);
  }
}
await click('[data-region="confirm"] button', 'Confirm');
await settle(1500);
const installedStatus = await evaluate('document.querySelector(\'[data-state="action-status"]\')?.textContent ?? ""');
if (!installedStatus.includes('installed modules/00-modules/server-nginx_docs.nix')) {
  throw new Error(`the install action did not report its output: ${installedStatus}`);
}

await click('[data-module="ojuny-server-modules:failing"] .module-select');
await settle(700);
const unknownServices = await evaluate('document.querySelector(\'[data-region="preview"] [data-state="services-unknown"]\')?.textContent ?? ""');
if (!unknownServices.includes('Service access information is unavailable')) {
  throw new Error(`the unknown service state is missing: ${unknownServices}`);
}
await click('[data-module="ojuny-server-modules:failing"] button', 'Install');
await settle(300);
await click('[data-region="confirm"] button', 'Confirm');
await settle(1200);
const failureMessage = await evaluate('document.querySelector(\'[data-state="action-error"]\')?.textContent ?? ""');
if (!failureMessage.includes('module is broken')) {
  throw new Error(`the CLI error is not shown unchanged: ${failureMessage}`);
}

const nextcloudRow = await evaluate(`(() => {
  const row = document.querySelector('[data-installed="modules/00-modules/server-nextcloud.nix"]');
  if (!row) return { error: 'the installed Nextcloud page is missing' };
  return {
    state: row.querySelector('.state')?.textContent.trim() ?? '',
    removeDisabled: [...row.querySelectorAll('button')].find((button) => button.textContent.trim() === 'Remove')?.disabled ?? null,
    reinstallDisabled: [...row.querySelectorAll('button')].find((button) => button.textContent.trim() === 'Reinstall')?.disabled ?? null,
  };
})()`);
if (nextcloudRow.error) throw new Error(nextcloudRow.error);
if (nextcloudRow.state !== 'stale') {
  throw new Error(`the stale installed page state is missing: ${nextcloudRow.state}`);
}
if (nextcloudRow.removeDisabled !== true) {
  throw new Error('remove is not disabled while the page is enabled');
}
if (nextcloudRow.reinstallDisabled !== false) {
  throw new Error('reinstall is disabled while the page is enabled');
}

await click('[data-installed="modules/00-modules/server-miniflux.nix"] button', 'Remove');
await settle(300);
const removeConfirm = await evaluate('document.querySelector(\'[data-region="confirm"]\')?.textContent ?? ""');
if (!removeConfirm.includes('modules/00-modules/server-miniflux.nix')) {
  throw new Error('the remove confirmation does not name the page');
}
await click('[data-region="confirm"] button', 'Confirm');
await settle(1200);
const removedStatus = await evaluate('document.querySelector(\'[data-state="action-status"]\')?.textContent ?? ""');
if (!removedStatus.includes('removed modules/00-modules/server-miniflux.nix')) {
  throw new Error(`the remove action did not report its output: ${removedStatus}`);
}

await click('[data-installed="modules/00-modules/server-family.nix"] button', 'Force remove');
await settle(300);
const forceConfirm = await evaluate('document.querySelector(\'[data-region="confirm"]\')?.textContent ?? ""');
if (!forceConfirm.includes('--force')) {
  throw new Error('the force remove confirmation does not name the --force path');
}
await click('[data-region="confirm"] button', 'Confirm');
await settle(1200);
const forcedStatus = await evaluate('document.querySelector(\'[data-state="action-status"]\')?.textContent ?? ""');
if (!forcedStatus.includes('removed modules/00-modules/server-family.nix')) {
  throw new Error(`the force remove action did not report its output: ${forcedStatus}`);
}

if (errors.length) throw new Error(`browser errors: ${errors.join('\n')}`);
console.log('server-modules browser smoke passed');
socket.close();
