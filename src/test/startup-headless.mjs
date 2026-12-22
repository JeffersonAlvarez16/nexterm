// Run against an already-built UI: node src/test/startup-headless.mjs /tmp/build /path/to/chrome-headless-shell
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtemp, readFile, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const [, , output, chromium] = process.argv;
assert(output && chromium && [resolve(tmpdir()), "/tmp"].some(dir => resolve(output).startsWith(`${dir}/`)),
  "Use a temporary build and a headless Chromium executable");
const { app: { security: { csp } } } = JSON.parse(await readFile(new URL("../../src-tauri/tauri.conf.json", import.meta.url), "utf8"));
const html = await readFile(join(output, "index.html"), "utf8");
const scripts = [...html.matchAll(/<script\b[^>]*>/g)].map(([tag]) => tag);
assert.match(scripts[0], /src="\/theme-bootstrap\.js"/);
assert.match(scripts[0], /blocking="render"/);
assert.doesNotMatch(scripts[0], /\b(module|async|defer)\b/);
assert(scripts.every(tag => /\bsrc=/.test(tag)), "The production HTML must not depend on inline scripts");
console.log("Built HTML: classic render-blocking script precedes app module");
const profile = await mkdtemp(join(tmpdir(), "nexterm-startup-chromium-"));
console.log(`Chromium profile: ${profile}`);

let requested = false;
let release;
const gate = new Promise(done => { release = done; });
const server = createServer(async (request, response) => {
  const path = new URL(request.url, "http://127.0.0.1").pathname;
  const file = path === "/" ? "/index.html" : path;
  if (!/^\/(?:index\.html|theme-bootstrap\.js|assets\/[\w.-]+\.(?:css|js))$/.test(file)) {
    response.writeHead(404).end();
    return;
  }
  if (file === "/theme-bootstrap.js") { requested = true; await gate; }
  try {
    const content = await readFile(join(output, file));
    const type = file.endsWith(".html") ? "text/html" : file.endsWith(".css") ? "text/css" : "text/javascript";
    response.writeHead(200, { "Content-Type": type, "Content-Security-Policy": csp, "Cache-Control": "no-store" }).end(content);
  } catch {
    response.writeHead(404).end();
  }
});
await new Promise(done => server.listen(0, "127.0.0.1", done));
const chrome = spawn(chromium, ["--headless", "--remote-debugging-pipe", "--disable-background-networking", "--no-first-run", "--disable-gpu", `--user-data-dir=${profile}`, "about:blank"], { stdio: ["ignore", "ignore", "ignore", "pipe", "pipe"] });
const pending = new Map();
let next = 0, sessionId, buffered = "";
const exceptions = [];
chrome.stdio[4].setEncoding("utf8");
chrome.stdio[4].on("data", (text) => {
  buffered += text;
  let end;
  while ((end = buffered.indexOf("\0")) >= 0) {
    const reply = JSON.parse(buffered.slice(0, end));
    buffered = buffered.slice(end + 1);
    if (reply.method === "Runtime.exceptionThrown") exceptions.push(reply.params.exceptionDetails.text);
    const waiter = pending.get(reply.id);
    if (!waiter) continue;
    pending.delete(reply.id);
    if (reply.error) waiter.reject(new Error(JSON.stringify(reply.error)));
    else waiter.resolve(reply.result);
  }
});
chrome.on("exit", () => {
  for (const { reject } of pending.values()) reject(new Error("Headless Chromium exited"));
});
function cdp(method, params = {}) {
  return new Promise((resolve, reject) => {
    pending.set(++next, { resolve, reject });
    chrome.stdio[3].write(`${JSON.stringify({ id: next, method, params, sessionId })}\0`);
  });
}
async function evaluate(expression) {
  const result = await cdp("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
  if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description ?? result.exceptionDetails.text);
  return result.result.value;
}
const delay = (ms) => new Promise(done => setTimeout(done, ms));
async function waitFor(condition, label) {
  for (let i = 0; i < 100; i++) {
    if (await condition()) return;
    await delay(50);
  }
  throw new Error(`Not observed: ${label}`);
}
const until = (expression) => waitFor(() => evaluate(`Boolean(${expression})`), expression);
async function key(key, code, windowsVirtualKeyCode, modifiers = 0) {
  for (const type of ["rawKeyDown", "keyUp"]) await cdp("Input.dispatchKeyEvent", { type, key, code, modifiers, windowsVirtualKeyCode });
}
const deadline = setTimeout(() => {
  console.error("Headless verification timed out");
  release();
  chrome.kill();
  server.close();
  process.exitCode = 1;
}, 30000);

try {
  const { targetId } = await cdp("Target.createTarget", { url: "about:blank" });
  ({ sessionId } = await cdp("Target.attachToTarget", { targetId, flatten: true }));
  await cdp("Page.enable");
  await cdp("Runtime.enable");
  await cdp("Emulation.setDeviceMetricsOverride", { width: 1280, height: 800, deviceScaleFactor: 1, mobile: false });
  await cdp("Page.addScriptToEvaluateOnNewDocument", { source: `(${function () {
    const waits = [];
    const host = { id: "demo", name: "Demo", host: "demo.example.test", port: 22, users: [{ id: "demo-user", username: "demo", authMethod: { type: "password" }, isDefault: true }], tunnels: [], createdAt: "2026-01-01", updatedAt: "2026-01-01" };
    localStorage.setItem("locale", "es");
    localStorage.setItem("nexterm-onboarding-completed", "true");
    localStorage.setItem("nexterm-theme", JSON.stringify({ state: { themeId: "nord" }, version: 0 }));
    if (location.search.includes("blocked")) Storage.prototype.getItem = () => { throw new Error("Storage denied"); };
    window.fixture = { paints: [], unlock: () => waits.forEach(done => done({ exists: true, unlocked: true })) };
    new PerformanceObserver((list) => {
      for (const entry of list.getEntries()) {
        window.fixture.paints.push({ name: entry.name, theme: document.documentElement.dataset.theme });
      }
    }).observe({ type: "paint", buffered: true });
    let callback = 0;
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
    window.__TAURI_INTERNALS__ = {
      metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
      transformCallback() { return ++callback; },
      unregisterCallback() {},
      async invoke(command) {
        switch (command) {
          case "vault_status": return new Promise(done => waits.push(done));
          case "load_profiles": return [host];
          case "connect": return "sample-session";
          case "open_terminal": return "sample-terminal";
          case "agent_access_enabled": return { enabled: false, kill_switch: false };
          case "plugin:event|listen": return ++callback;
          case "plugin:app|version": return "0.6.0";
          default: return null;
        }
      },
    };
  }.toString()})()` });
  const addr = `http://127.0.0.1:${server.address().port}/`;
  await cdp("Page.navigate", { url: addr });
  await waitFor(() => requested, "pending classic bootstrap request");
  await delay(450);
  assert.equal(await evaluate("performance.getEntriesByType('paint').length"), 0);
  console.log("No paint during the delayed bootstrap (450 ms)");
  release();
  await until("window.fixture.paints.some(p => p.name === 'first-paint') && document.querySelector('.startup-screen')");
  assert.equal(await evaluate("window.fixture.paints.find(p => p.name === 'first-paint').theme"), "nord");
  assert.equal(await evaluate("!!document.querySelector('.app-layout,.vault-overlay')"), false);
  const { data } = await cdp("Page.captureScreenshot", { format: "png" });
  await writeFile(join(output, "startup-first-frame.png"), Buffer.from(data, "base64"));
  console.log(`Saved theme at first paint: nord; ${join(output, "startup-first-frame.png")}`);

  await evaluate("window.fixture.unlock()");
  await until("document.querySelector('.lp-action-btn-connect')");
  await evaluate("document.querySelector('.lp-action-btn-connect').click()");
  await until("document.querySelector('.xterm-helper-textarea')");
  await evaluate("document.querySelector('.sidebar-search-input').focus()");
  const mod = await evaluate("/Mac/.test(navigator.platform) ? 4 : 2");
  await key("k", "KeyK", 75, mod);
  await until("document.activeElement.matches('.qs-input') && document.querySelector('[role=option][aria-current=true]')");
  await key("Enter", "Enter", 13);
  await until("document.activeElement.matches('.xterm-helper-textarea') && !document.querySelector('dialog[open]')");
  console.log("Selecting the current session focuses the existing desktop terminal, not sidebar search");

  await cdp("Page.navigate", { url: `${addr}?storage=blocked` });
  await until("location.search.includes('blocked') && document.querySelector('.startup-screen')");
  assert.equal(await evaluate("document.documentElement.dataset.theme"), "graphite-orange");
  await evaluate("window.fixture.unlock()");
  await until("document.querySelector('.app-layout')");
  assert.deepEqual(exceptions, []);
  console.log("The full startup also succeeds with localStorage.getItem throwing");
} finally {
  clearTimeout(deadline);
  release();
  chrome.kill();
  server.close();
}
