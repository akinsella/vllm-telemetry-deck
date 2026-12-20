#!/usr/bin/env node
// Records the README screenshot and animated demo from the real dashboard.
//
// Development-only tooling; the app itself has no Node dependency. Requirements:
//   - Python 3 (mock_server.py) and a built dashboard binary
//   - Google Chrome or Chromium (override with CHROME_BIN)
//   - ffmpeg (override with FFMPEG_BIN)
//
// Usage:
//   cargo build --release
//   node scripts/capture_demo.mjs
//
// Outputs docs/media/overview.png, docs/media/demo.mp4 and docs/media/demo.gif.
// Everything is rendered from scripts/mock_server.py's synthetic data on loopback.

import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import net from 'node:net';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const OUT_DIR = path.join(ROOT, 'docs', 'media');
const VIEW = { width: 1920, height: 1080 };
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function fail(message) {
  console.error(`capture_demo: ${message}`);
  process.exit(1);
}

function findBinary() {
  if (process.env.VLLM_DECK_BIN) return path.resolve(process.env.VLLM_DECK_BIN);
  for (const candidate of ['target/release/vllm-telemetry-deck', 'target/debug/vllm-telemetry-deck']) {
    const full = path.join(ROOT, candidate);
    if (existsSync(full)) return full;
  }
  fail('dashboard binary not found; run `cargo build --release` first or set VLLM_DECK_BIN');
}

function findChrome() {
  if (process.env.CHROME_BIN) return process.env.CHROME_BIN;
  const candidates = [
    '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
    '/Applications/Chromium.app/Contents/MacOS/Chromium',
    '/usr/bin/google-chrome',
    '/usr/bin/chromium',
    '/usr/bin/chromium-browser',
  ];
  const found = candidates.find((candidate) => existsSync(candidate));
  if (!found) fail('Chrome/Chromium not found; set CHROME_BIN');
  return found;
}

function findFfmpeg() {
  const bin = process.env.FFMPEG_BIN || 'ffmpeg';
  const probe = spawnSync(bin, ['-version'], { stdio: 'ignore' });
  if (probe.status !== 0) fail(`ffmpeg not found (${bin}); install it or set FFMPEG_BIN`);
  return bin;
}

function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
}

async function waitFor(url, label, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  let lastError;
  while (Date.now() < deadline) {
    try {
      const response = await fetch(url);
      if (response.ok) return response;
      lastError = new Error(`HTTP ${response.status}`);
    } catch (error) {
      lastError = error;
    }
    await sleep(100);
  }
  fail(`timed out waiting for ${label} (${url}): ${lastError?.message || 'no response'}`);
}

function launch(command, args, options = {}) {
  return spawn(command, args, {
    cwd: ROOT,
    stdio: 'ignore',
    detached: process.platform !== 'win32',
    ...options,
  });
}

async function stop(child) {
  if (!child || child.exitCode !== null || child.signalCode !== null) return;
  try {
    if (process.platform !== 'win32') process.kill(-child.pid, 'SIGTERM');
    else child.kill();
  } catch {
    return;
  }
  for (let i = 0; i < 20; i += 1) {
    if (child.exitCode !== null || child.signalCode !== null) return;
    await sleep(50);
  }
  try {
    if (process.platform !== 'win32') process.kill(-child.pid, 'SIGKILL');
    else child.kill('SIGKILL');
  } catch {
    /* already gone */
  }
}

class Cdp {
  static async connect(wsUrl) {
    const socket = new WebSocket(wsUrl);
    await new Promise((resolve, reject) => {
      socket.onopen = resolve;
      socket.onerror = reject;
    });
    return new Cdp(socket);
  }

  constructor(socket) {
    this.socket = socket;
    this.nextId = 0;
    this.pending = new Map();
    this.handlers = new Map();
    socket.onmessage = (event) => {
      const message = JSON.parse(event.data);
      if (message.id && this.pending.has(message.id)) {
        const pending = this.pending.get(message.id);
        this.pending.delete(message.id);
        if (message.error) pending.reject(new Error(JSON.stringify(message.error)));
        else pending.resolve(message.result);
        return;
      }
      const handler = this.handlers.get(message.method);
      if (handler) handler(message.params);
    };
  }

  on(method, handler) {
    this.handlers.set(method, handler);
  }

  send(method, params = {}) {
    const id = ++this.nextId;
    this.socket.send(JSON.stringify({ id, method, params }));
    return new Promise((resolve, reject) => this.pending.set(id, { resolve, reject }));
  }

  async evaluate(expression) {
    const result = await this.send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
    if (result.exceptionDetails) {
      throw new Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text || 'evaluation failed');
    }
    return result.result.value;
  }

  async metrics() {
    await this.send('Emulation.setDeviceMetricsOverride', {
      width: VIEW.width,
      height: VIEW.height,
      deviceScaleFactor: 1,
      mobile: false,
    });
  }

  async waitFor(selector, timeoutMs = 15000) {
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      if (await this.evaluate(`Boolean(document.querySelector(${JSON.stringify(selector)}))`)) return;
      await sleep(100);
    }
    fail(`timed out waiting for ${selector}`);
  }

  async point(selector) {
    const point = await this.evaluate(`(() => {
      const el = document.querySelector(${JSON.stringify(selector)});
      if (!el) return null;
      const r = el.getBoundingClientRect();
      return { x: Math.round(r.left + r.width / 2), y: Math.round(r.top + r.height / 2) };
    })()`);
    if (!point) throw new Error(`element not found: ${selector}`);
    return point;
  }

  async move(selector, settleMs = 460) {
    const point = await this.point(selector);
    await this.evaluate(`window.__demoCursor(${point.x}, ${point.y})`);
    await sleep(settleMs);
    return point;
  }

  async click(selector, settleMs = 180) {
    const point = await this.move(selector);
    await this.evaluate('window.__demoPulse()');
    await this.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: point.x, y: point.y });
    await this.send('Input.dispatchMouseEvent', { type: 'mousePressed', x: point.x, y: point.y, button: 'left', clickCount: 1 });
    await this.send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: point.x, y: point.y, button: 'left', clickCount: 1 });
    await sleep(settleMs);
  }

  close() {
    try {
      this.socket.close();
    } catch {
      /* ignore */
    }
  }
}

async function installCursor(cdp) {
  await cdp.evaluate(`(() => {
    if (document.getElementById('demo-cursor')) return;
    const style = document.createElement('style');
    style.textContent = \`
      #demo-cursor {
        position: fixed; left: 0; top: 0; width: 22px; height: 22px;
        margin: -11px 0 0 -11px; border-radius: 999px; box-sizing: border-box;
        border: 2px solid rgba(255, 255, 255, 0.95);
        background: rgba(157, 192, 255, 0.32);
        box-shadow: 0 2px 10px rgba(0, 0, 0, 0.5);
        z-index: 2147483647; pointer-events: none; opacity: 0;
        transition: transform 420ms cubic-bezier(0.22, 0.8, 0.28, 1), opacity 160ms ease;
      }
      #demo-cursor.on { opacity: 1; }
      #demo-cursor::after {
        content: ''; position: absolute; inset: 6px; border-radius: 999px; background: #fff;
      }
      #demo-cursor.pulse::before {
        content: ''; position: absolute; inset: -9px; border-radius: 999px;
        border: 2px solid rgba(255, 255, 255, 0.85); animation: demo-ping 380ms ease-out;
      }
      @keyframes demo-ping {
        from { transform: scale(0.55); opacity: 0.95; }
        to { transform: scale(1.35); opacity: 0; }
      }
    \`;
    document.head.appendChild(style);
    const cursor = document.createElement('div');
    cursor.id = 'demo-cursor';
    document.body.appendChild(cursor);
    window.__demoCursor = (x, y) => {
      cursor.style.transform = \`translate3d(\${x}px, \${y}px, 0)\`;
      cursor.classList.add('on');
    };
    window.__demoPulse = () => {
      cursor.classList.remove('pulse');
      void cursor.offsetWidth;
      cursor.classList.add('pulse');
    };
  })()`);
}

function runFfmpeg(ffmpeg, args, cwd) {
  const result = spawnSync(ffmpeg, args, { cwd, stdio: ['ignore', 'ignore', 'pipe'], encoding: 'utf8' });
  if (result.status !== 0) fail(`ffmpeg failed: ${result.stderr || 'unknown error'}`);
}

function writeFrames(frames, framesDir) {
  if (frames.length < 5) fail(`screencast produced too few frames (${frames.length})`);
  const firstTs = frames[0].ts;
  let list = 'ffconcat version 1.0\n';
  for (let i = 0; i < frames.length; i += 1) {
    const name = `frame-${String(i).padStart(5, '0')}.jpg`;
    writeFileSync(path.join(framesDir, name), Buffer.from(frames[i].data, 'base64'));
    const start = Math.max(0, frames[i].ts - firstTs);
    const next = i + 1 < frames.length ? Math.max(start + 0.001, frames[i + 1].ts - firstTs) : start + 0.8;
    list += `file '${name}'\nduration ${(next - start).toFixed(4)}\n`;
  }
  list += `file 'frame-${String(frames.length - 1).padStart(5, '0')}.jpg'\n`;
  writeFileSync(path.join(framesDir, 'frames.ffconcat'), list);
  return Math.max(0.8, frames[frames.length - 1].ts - firstTs + 0.8);
}

async function main() {
  const binary = findBinary();
  const chrome = findChrome();
  const ffmpeg = findFfmpeg();
  const workDir = mkdtempSync(path.join(tmpdir(), 'vllm-telemetry-demo-'));
  const framesDir = path.join(workDir, 'frames');
  mkdirSync(framesDir, { recursive: true });
  mkdirSync(OUT_DIR, { recursive: true });

  const children = [];
  let cdp = null;
  try {
    const mockPort = await freePort();
    const appPort = await freePort();
    const debugPort = await freePort();

    children.push(launch('python3', ['scripts/mock_server.py', '--port', String(mockPort)]));
    await waitFor(`http://127.0.0.1:${mockPort}/health`, 'mock server');
    children.push(
      launch(binary, [
        '--url',
        `http://127.0.0.1:${mockPort}`,
        '--port',
        String(appPort),
        '--refresh-ms',
        '500',
        // The UI's smallest fixed window is 30 s; one point per second fills it before capture,
        // while the production default is a five-minute window with up to 300 points.
        '--history',
        '30',
        '--theme',
        'default',
      ]),
    );
    await waitFor(`http://127.0.0.1:${appPort}/health`, 'dashboard');

    children.push(
      launch(chrome, [
        '--headless=new',
        `--remote-debugging-port=${debugPort}`,
        `--user-data-dir=${path.join(workDir, 'chrome-profile')}`,
        '--no-first-run',
        '--no-default-browser-check',
        '--disable-gpu',
        '--hide-scrollbars',
        `--window-size=${VIEW.width},${VIEW.height}`,
        'about:blank',
      ]),
    );
    const listResponse = await waitFor(`http://127.0.0.1:${debugPort}/json/list`, 'Chrome DevTools');
    const targets = await listResponse.json();
    const page = targets.find((target) => target.type === 'page');
    if (!page) fail('Chrome did not expose a page target');

    cdp = await Cdp.connect(page.webSocketDebuggerUrl);
    await cdp.send('Page.enable');
    await cdp.send('Runtime.enable');
    await cdp.metrics();
    await cdp.send('Page.navigate', { url: `http://127.0.0.1:${appPort}/` });
    await cdp.waitFor('#main .bento');
    await cdp.waitFor('#status .badge');
    for (let i = 0; i < 40; i += 1) {
      if (await cdp.evaluate(`document.querySelector('#status .badge')?.textContent === 'live'`)) break;
      await sleep(100);
    }
    await cdp.evaluate(`localStorage.removeItem('vllm-telemetry-theme'); localStorage.removeItem('vllm-telemetry-sidebar'); localStorage.removeItem('vllm-telemetry-sidebar-width'); localStorage.removeItem('vllm-telemetry-average'); localStorage.setItem('vllm-telemetry-window', '30');`);
    await cdp.send('Page.reload');
    await cdp.waitFor('#main .bento');
    // Fill the 30 s history window before taking the static screenshot and recording the demo.
    await sleep(32000);

    // Static README screenshot: clean default-theme overview, no demo cursor.
    const screenshot = await cdp.send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false });
    writeFileSync(path.join(OUT_DIR, 'overview.png'), Buffer.from(screenshot.data, 'base64'));

    // Animated demo: live overview, inspector, every view, a streaming probe and theme cycling.
    await installCursor(cdp);
    const frames = [];
    let recording = false;
    cdp.on('Page.screencastFrame', (params) => {
      if (recording) frames.push({ data: params.data, ts: params.metadata.timestamp });
      cdp.send('Page.screencastFrameAck', { sessionId: params.sessionId }).catch(() => {});
    });
    await cdp.send('Page.startScreencast', {
      format: 'jpeg',
      quality: 95,
      maxWidth: VIEW.width,
      maxHeight: VIEW.height,
      everyNthFrame: 1,
    });
    recording = true;
    await sleep(1100);

    await cdp.move('.vital[data-inspect="running"]');
    await cdp.click('.vital[data-inspect="running"]', 180);
    await sleep(2100);
    await cdp.click('#inspector [data-action="close-inspector"]', 750);

    await cdp.click('.nav-item[data-tab="latency"]', 1900);
    await cdp.click('.nav-item[data-tab="engine"]', 1950);
    await cdp.click('.nav-item[data-tab="reliability"]', 1950);
    await cdp.click('.nav-item[data-tab="speculation"]', 1950);
    await cdp.click('.nav-item[data-tab="probes"]', 1350);

    await cdp.click('[data-action="probe"]', 250);
    let probeStatus = '';
    for (let i = 0; i < 100; i += 1) {
      probeStatus = await cdp.evaluate(`document.querySelector('.probe-status')?.textContent || ''`);
      if (probeStatus.includes('Succeeded') || probeStatus.includes('Failed')) break;
      await sleep(100);
    }
    if (!probeStatus.includes('Succeeded')) {
      fail(`live probe did not succeed during demo capture (${probeStatus || 'no status'})`);
    }
    await sleep(2400);

    await cdp.click('.nav-item[data-tab="overview"]', 1250);

    for (let i = 0; i < 8; i += 1) {
      // The cursor is already over the theme button; click it in place.
      const point = await cdp.point('.side-btn[data-action="theme"]');
      await cdp.evaluate('window.__demoPulse()');
      await cdp.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: point.x, y: point.y });
      await cdp.send('Input.dispatchMouseEvent', { type: 'mousePressed', x: point.x, y: point.y, button: 'left', clickCount: 1 });
      await cdp.send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: point.x, y: point.y, button: 'left', clickCount: 1 });
      await sleep(310);
    }
    await sleep(1600);
    if ((await cdp.evaluate('document.documentElement.dataset.theme')) !== 'purple') {
      fail('theme cycle did not finish on the purple theme');
    }

    recording = false;
    await cdp.send('Page.stopScreencast');
    await sleep(200);

    const duration = writeFrames(frames, framesDir);
    const mp4Path = path.join(OUT_DIR, 'demo.mp4');
    const gifPath = path.join(OUT_DIR, 'demo.gif');
    runFfmpeg(
      ffmpeg,
      [
        '-y',
        '-loglevel',
        'error',
        '-f',
        'concat',
        '-safe',
        '0',
        '-i',
        'frames.ffconcat',
        '-vf',
        'fps=30,scale=in_range=full:out_range=tv,format=yuv420p',
        '-c:v',
        'libx264',
        '-preset',
        'slow',
        '-crf',
        '18',
        '-movflags',
        '+faststart',
        '-an',
        mp4Path,
      ],
      framesDir,
    );
    runFfmpeg(
      ffmpeg,
      [
        '-y',
        '-loglevel',
        'error',
        '-i',
        mp4Path,
        '-vf',
        'fps=15,scale=1080:-1:flags=lanczos,split[s0][s1];[s0]palettegen=max_colors=256:stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle',
        '-loop',
        '0',
        gifPath,
      ],
      framesDir,
    );

    console.log(`captured ${frames.length} frames, ${duration.toFixed(1)}s`);
    console.log(`  ${path.relative(ROOT, path.join(OUT_DIR, 'overview.png'))}`);
    console.log(`  ${path.relative(ROOT, mp4Path)}`);
    console.log(`  ${path.relative(ROOT, gifPath)}`);
  } finally {
    cdp?.close();
    await Promise.all(children.map((child) => stop(child)));
    if (process.env.KEEP_DEMO_FRAMES) console.log(`frames kept in ${workDir}`);
    else rmSync(workDir, { recursive: true, force: true });
  }
}

main().catch((error) => {
  console.error(error?.stack || String(error));
  process.exit(1);
});
