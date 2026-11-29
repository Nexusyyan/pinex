#!/usr/bin/env node
/**
 * Deterministic zero-dependency Pinex brand asset generator.
 *
 * Visual metaphor: Offset Floating Glass Panes + 45deg Sculpted Emerald Pushpin
 * on the approved Light Ceramic Tile (#ffffff -> #f1f7f4).
 *
 * Generates and synchronizes all brand surfaces in one pass:
 *   - src-tauri/icons/logo.svg                    (1024x1024 master vector)
 *   - src-tauri/icons/{icon,32x32,64x64,128x128,128x128@2x}.png
 *   - src-tauri/icons/icon.ico                    (16, 24, 32, 48, 64, 128, 256px)
 *   - src-tauri/icons/icon.icns                   (16..1024px Apple ICNS)
 *   - src-tauri/icons/tray-{template,light,dark}.png (44x44 monochrome tray icons)
 *   - public/favicon.svg                          (full-bleed optical web favicon)
 *   - assets/social-preview.svg & .png            (1280x640 GitHub social preview)
 *
 * Usage:
 *   node scripts/generate-pinex-assets.mjs
 */

import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_ROOT = path.resolve(__dirname, "..");

function buildMasterLogoSvg({
  uid = "pinex",
  size = 1024,
  shape = "macos",
} = {}) {
  // macOS squircle optical framing (96..928) vs full-bleed small/win11 tile (48..976)
  const tile =
    shape === "full"
      ? { x: 40, y: 40, w: 944, h: 944, rx: 196, rimW: 8 }
      : shape === "win11"
        ? { x: 64, y: 64, w: 896, h: 896, rx: 148, rimW: 6 }
        : { x: 96, y: 96, w: 832, h: 832, rx: 196, rimW: 6 };

  return `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="0 0 1024 1024" fill="none">
  <defs>
    <linearGradient id="${uid}-bg" x1="512" y1="${tile.y}" x2="512" y2="${tile.y + tile.h}" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#ffffff" />
      <stop offset="100%" stop-color="#f1f7f4" />
    </linearGradient>
    <radialGradient id="${uid}-glow" cx="690" cy="250" r="520" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#10b981" stop-opacity="0.12" />
      <stop offset="100%" stop-color="#10b981" stop-opacity="0" />
    </radialGradient>
    <linearGradient id="${uid}-pane" x1="584" y1="248" x2="584" y2="672" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#1e293b" />
      <stop offset="100%" stop-color="#0f172a" />
    </linearGradient>
    <linearGradient id="${uid}-tack" x1="0" y1="-110" x2="0" y2="128" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#34d399" />
      <stop offset="55%" stop-color="#10b981" />
      <stop offset="100%" stop-color="#059669" />
    </linearGradient>
  </defs>
  <rect x="${tile.x}" y="${tile.y}" width="${tile.w}" height="${tile.h}" rx="${tile.rx}" fill="url(#${uid}-bg)" />
  <rect x="${tile.x}" y="${tile.y}" width="${tile.w}" height="${tile.h}" rx="${tile.rx}" fill="url(#${uid}-glow)" />
  <rect x="${tile.x + 2}" y="${tile.y + 2}" width="${tile.w - 4}" height="${tile.h - 4}" rx="${tile.rx - 2}" stroke="#cbd5e1" stroke-opacity="0.85" stroke-width="${tile.rimW}" />
  <!-- Recessed translucent capture frame -->
  <rect x="228" y="366" width="404" height="404" rx="76" fill="#e2e8f0" fill-opacity="0.78" stroke="#94a3b8" stroke-opacity="0.58" stroke-width="18" />
  <!-- Elevated obsidian glass pin pane -->
  <rect x="372" y="274" width="424" height="424" rx="84" fill="#000000" opacity="0.18" />
  <rect x="372" y="248" width="424" height="424" rx="84" fill="url(#${uid}-pane)" />
  <!-- Sculpted 45deg emerald geometric pushpin -->
  <g transform="translate(584 460) rotate(45)">
    <path d="M -18 40 H 18 L 4 122 Q 0 132 -4 122 Z" fill="#059669" />
    <rect x="-74" y="-108" width="148" height="42" rx="21" fill="url(#${uid}-tack)" />
    <path d="M -42 -68 H 42 L 62 12 H -62 Z" fill="url(#${uid}-tack)" />
    <rect x="-86" y="4" width="172" height="38" rx="19" fill="url(#${uid}-tack)" />
  </g>
</svg>
`;
}

function buildTraySvg(color = "#000000", size = 44, badge = "none") {
  const badgeColor =
    badge === "active"
      ? color === "#ffffff"
        ? "#34d399"
        : "#10b981"
      : badge === "warn"
        ? color === "#ffffff"
          ? "#fbbf24"
          : "#f59e0b"
        : null;
  const badgeMarkup = badgeColor
    ? `
  <circle cx="19.2" cy="18.8" r="4.0" fill="${color === "#ffffff" ? "#141416" : "#ffffff"}" fill-opacity="0.92" />
  <circle cx="19.2" cy="18.8" r="2.8" fill="${badgeColor}" />`
    : "";
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="0 0 24 24" fill="none">
  <path d="M 13.4 19.8 H 6.4 Q 4.2 19.8 4.2 17.6 V 10.6 Q 4.2 8.6 6.2 8.6 H 8.4" stroke="${color}" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round" />
  <rect x="8.6" y="4.2" width="11.2" height="11.2" rx="2.6" stroke="${color}" stroke-width="2.1" />
  <circle cx="14.2" cy="9.8" r="2.2" fill="${color}" />${badgeMarkup}
</svg>
`;
}

function buildSocialPreviewSvg() {
  return `<svg xmlns="http://www.w3.org/2000/svg" width="1280" height="640" viewBox="0 0 1280 640" fill="none">
  <defs>
    <linearGradient id="sp-canvas" x1="0" y1="0" x2="1280" y2="640" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#0b1120" />
      <stop offset="55%" stop-color="#111827" />
      <stop offset="100%" stop-color="#0f172a" />
    </linearGradient>
    <radialGradient id="sp-emerald" cx="310" cy="300" r="420" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#10b981" stop-opacity="0.22" />
      <stop offset="100%" stop-color="#10b981" stop-opacity="0" />
    </radialGradient>
    <radialGradient id="sp-cobalt" cx="1050" cy="140" r="460" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#60cdff" stop-opacity="0.14" />
      <stop offset="100%" stop-color="#60cdff" stop-opacity="0" />
    </radialGradient>
    <linearGradient id="sp-tile-bg" x1="512" y1="96" x2="512" y2="928" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#ffffff" />
      <stop offset="100%" stop-color="#f1f7f4" />
    </linearGradient>
    <radialGradient id="sp-tile-glow" cx="690" cy="250" r="520" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#10b981" stop-opacity="0.14" />
      <stop offset="100%" stop-color="#10b981" stop-opacity="0" />
    </radialGradient>
    <linearGradient id="sp-pane" x1="584" y1="248" x2="584" y2="672" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#1e293b" />
      <stop offset="100%" stop-color="#0f172a" />
    </linearGradient>
    <linearGradient id="sp-tack" x1="0" y1="-110" x2="0" y2="128" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#34d399" />
      <stop offset="55%" stop-color="#10b981" />
      <stop offset="100%" stop-color="#059669" />
    </linearGradient>
  </defs>

  <rect width="1280" height="640" fill="url(#sp-canvas)" />
  <rect width="1280" height="640" fill="url(#sp-emerald)" />
  <rect width="1280" height="640" fill="url(#sp-cobalt)" />

  <!-- Subtle architectural grid lines -->
  <g stroke="#ffffff" stroke-opacity="0.04" stroke-width="1">
    <line x1="0" y1="160" x2="1280" y2="160" />
    <line x1="0" y1="320" x2="1280" y2="320" />
    <line x1="0" y1="480" x2="1280" y2="480" />
    <line x1="320" y1="0" x2="320" y2="640" />
    <line x1="640" y1="0" x2="640" y2="640" />
    <line x1="960" y1="0" x2="960" y2="640" />
  </g>

  <!-- Left: Light Ceramic Tile Emblem -->
  <g transform="translate(88 128) scale(0.375)">
    <rect x="96" y="122" width="832" height="832" rx="196" fill="#000000" opacity="0.45" />
    <rect x="96" y="96" width="832" height="832" rx="196" fill="url(#sp-tile-bg)" />
    <rect x="96" y="96" width="832" height="832" rx="196" fill="url(#sp-tile-glow)" />
    <rect x="98" y="98" width="828" height="828" rx="194" stroke="#cbd5e1" stroke-opacity="0.88" stroke-width="6" />
    <rect x="228" y="366" width="404" height="404" rx="76" fill="#e2e8f0" fill-opacity="0.78" stroke="#94a3b8" stroke-opacity="0.58" stroke-width="18" />
    <rect x="372" y="274" width="424" height="424" rx="84" fill="#000000" opacity="0.18" />
    <rect x="372" y="248" width="424" height="424" rx="84" fill="url(#sp-pane)" />
    <g transform="translate(584 460) rotate(45)">
      <path d="M -18 40 H 18 L 4 122 Q 0 132 -4 122 Z" fill="#059669" />
      <rect x="-74" y="-108" width="148" height="42" rx="21" fill="url(#sp-tack)" />
      <path d="M -42 -68 H 42 L 62 12 H -62 Z" fill="url(#sp-tack)" />
      <rect x="-86" y="4" width="172" height="38" rx="19" fill="url(#sp-tack)" />
    </g>
  </g>

  <!-- Right: Wordmark & Architecture Metrics -->
  <g transform="translate(520 176)">
    <rect x="0" y="0" width="284" height="34" rx="17" fill="#10b981" fill-opacity="0.16" stroke="#34d399" stroke-opacity="0.45" stroke-width="1" />
    <circle cx="20" cy="17" r="4.5" fill="#34d399" />
    <text x="36" y="22" fill="#a7f3d0" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI Variable Text', 'Segoe UI', system-ui, sans-serif" font-size="14" font-weight="600" letter-spacing="0.06em">RUST + NATIVE OS WINDOWS</text>

    <text x="0" y="120" fill="#f8fafc" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI Variable Display', 'Segoe UI', system-ui, sans-serif" font-size="84" font-weight="700" letter-spacing="-0.03em">Pinex</text>
    <text x="0" y="170" fill="#cbd5e1" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI Variable Text', 'Segoe UI', system-ui, sans-serif" font-size="25" font-weight="400">Ultra-low-memory screenshot, vector annotation,</text>
    <text x="0" y="206" fill="#cbd5e1" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI Variable Text', 'Segoe UI', system-ui, sans-serif" font-size="25" font-weight="400">floating pin, native OCR &amp; recording for macOS + Windows.</text>

    <!-- Stat Badges -->
    <g transform="translate(0 250)">
      <rect x="0" y="0" width="196" height="68" rx="10" fill="#ffffff" fill-opacity="0.05" stroke="#ffffff" stroke-opacity="0.12" stroke-width="1" />
      <text x="18" y="30" fill="#34d399" font-family="ui-monospace, 'SF Mono', 'Cascadia Mono', monospace" font-size="24" font-weight="700">13 MB</text>
      <text x="18" y="52" fill="#94a3b8" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI', sans-serif" font-size="13">Idle Footprint</text>

      <rect x="214" y="0" width="212" height="68" rx="10" fill="#ffffff" fill-opacity="0.05" stroke="#ffffff" stroke-opacity="0.12" stroke-width="1" />
      <text x="232" y="30" fill="#60cdff" font-family="ui-monospace, 'SF Mono', 'Cascadia Mono', monospace" font-size="24" font-weight="700">0 WebViews</text>
      <text x="232" y="52" fill="#94a3b8" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI', sans-serif" font-size="13">Resident at Idle</text>

      <rect x="444" y="0" width="210" height="68" rx="10" fill="#ffffff" fill-opacity="0.05" stroke="#ffffff" stroke-opacity="0.12" stroke-width="1" />
      <text x="462" y="30" fill="#f8fafc" font-family="ui-monospace, 'SF Mono', 'Cascadia Mono', monospace" font-size="24" font-weight="700">0.0 MB</text>
      <text x="462" y="52" fill="#94a3b8" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI', sans-serif" font-size="13">Post-Worker Residual</text>
    </g>
  </g>
</svg>
`;
}

function findBrowserBinary() {
  const candidates =
    process.platform === "win32"
      ? [
          "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
          "C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe",
          "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
          "C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe",
        ]
      : process.platform === "darwin"
        ? [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
          ]
        : [
            "/usr/bin/google-chrome",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/usr/bin/microsoft-edge",
          ];

  for (const bin of candidates) {
    if (fs.existsSync(bin)) return bin;
  }
  throw new Error(
    "No local Chromium/Edge/Chrome binary found for headless SVG rasterization.",
  );
}

async function rasterizeBatch(jobs) {
  const browserBin = findBrowserBinary();
  const userDataDir = fs.mkdtempSync(path.join(os.tmpdir(), "pinex-raster-"));
  const results = new Map();

  let resolveDone;
  let rejectDone;
  const donePromise = new Promise((resolve, reject) => {
    resolveDone = resolve;
    rejectDone = reject;
  });

  const jobsPayload = JSON.stringify(
    jobs.map((j) => ({
      id: j.id,
      width: j.width,
      height: j.height,
      svg: j.svg,
      wantRgba: Boolean(j.wantRgba),
    })),
  );

  const html = `<!doctype html>
<html>
<head><meta charset="utf-8" /></head>
<body style="margin:0;background:transparent;">
<script>
const JOBS = ${jobsPayload};
function rasterizeOne(job) {
  return new Promise((resolve, reject) => {
    const xml = '<?xml version="1.0" encoding="UTF-8"?>\\n' + job.svg;
    const blob = new Blob([xml], { type: 'image/svg+xml;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const img = new Image();
    img.width = job.width;
    img.height = job.height;
    img.onload = () => {
      try {
        const canvas = document.createElement('canvas');
        canvas.width = job.width;
        canvas.height = job.height;
        const ctx = canvas.getContext('2d');
        ctx.clearRect(0, 0, job.width, job.height);
        ctx.imageSmoothingEnabled = true;
        ctx.imageSmoothingQuality = 'high';
        ctx.drawImage(img, 0, 0, job.width, job.height);
        const pngBase64 = canvas.toDataURL('image/png').split(',')[1];
        let rgbaBase64 = null;
        if (job.wantRgba) {
          const data = ctx.getImageData(0, 0, job.width, job.height).data;
          let binary = '';
          const chunk = 0x8000;
          for (let i = 0; i < data.length; i += chunk) {
            binary += String.fromCharCode.apply(null, data.subarray(i, i + chunk));
          }
          rgbaBase64 = btoa(binary);
        }
        URL.revokeObjectURL(url);
        resolve({ id: job.id, pngBase64, rgbaBase64 });
      } catch (err) {
        URL.revokeObjectURL(url);
        reject(err);
      }
    };
    img.onerror = () => {
      URL.revokeObjectURL(url);
      reject(new Error('Image load failed for ' + job.id));
    };
    img.src = url;
  });
}
(async () => {
  try {
    for (const job of JOBS) {
      const out = await rasterizeOne(job);
      await fetch('/result', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(out),
      });
    }
    await fetch('/done', { method: 'POST', body: 'ok' });
  } catch (err) {
    await fetch('/error', { method: 'POST', body: String(err && err.stack ? err.stack : err) });
  }
})();
</script>
</body>
</html>`;

  const server = http.createServer((req, res) => {
    if (req.method === "GET" && req.url === "/") {
      res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
      res.end(html);
      return;
    }
    if (req.method === "POST") {
      const chunks = [];
      req.on("data", (c) => chunks.push(c));
      req.on("end", () => {
        const body = Buffer.concat(chunks).toString("utf8");
        res.writeHead(200, { "Content-Type": "text/plain" });
        res.end("ok");
        if (req.url === "/result") {
          const parsed = JSON.parse(body);
          results.set(parsed.id, {
            png: Buffer.from(parsed.pngBase64, "base64"),
            rgba: parsed.rgbaBase64
              ? Buffer.from(parsed.rgbaBase64, "base64")
              : null,
          });
        } else if (req.url === "/done") {
          resolveDone();
        } else if (req.url === "/error") {
          rejectDone(new Error(`Browser rasterizer error: ${body}`));
        }
      });
      return;
    }
    res.writeHead(404);
    res.end();
  });

  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address();
  const child = spawn(
    browserBin,
    [
      "--headless=new",
      "--disable-gpu",
      "--no-first-run",
      "--no-default-browser-check",
      "--disable-background-networking",
      "--disable-extensions",
      `--user-data-dir=${userDataDir}`,
      "--window-size=1280,720",
      `http://127.0.0.1:${port}/`,
    ],
    { stdio: "ignore" },
  );

  const timeout = setTimeout(() => {
    rejectDone(new Error("Headless browser rasterization timed out after 30s"));
  }, 30000);

  try {
    await donePromise;
  } finally {
    clearTimeout(timeout);
    try {
      child.kill();
    } catch {
      // ignore
    }
    server.close();
    setTimeout(() => {
      try {
        fs.rmSync(userDataDir, { recursive: true, force: true });
      } catch {
        // ignore
      }
    }, 300);
  }

  return results;
}

function encodeIcoBmpDib(width, height, rgba) {
  const headerSize = 40;
  const pixelBytes = width * height * 4;
  const andRowStride = Math.ceil(width / 32) * 4;
  const andMaskBytes = andRowStride * height;
  const buf = Buffer.alloc(headerSize + pixelBytes + andMaskBytes);

  buf.writeUInt32LE(headerSize, 0);
  buf.writeInt32LE(width, 4);
  buf.writeInt32LE(height * 2, 8);
  buf.writeUInt16LE(1, 12);
  buf.writeUInt16LE(32, 14);
  buf.writeUInt32LE(0, 16);
  buf.writeUInt32LE(pixelBytes + andMaskBytes, 20);

  let dst = headerSize;
  for (let y = height - 1; y >= 0; y--) {
    for (let x = 0; x < width; x++) {
      const src = (y * width + x) * 4;
      buf[dst++] = rgba[src + 2];
      buf[dst++] = rgba[src + 1];
      buf[dst++] = rgba[src];
      buf[dst++] = rgba[src + 3];
    }
  }

  const andStart = headerSize + pixelBytes;
  for (let y = height - 1; y >= 0; y--) {
    const rowOffset = andStart + (height - 1 - y) * andRowStride;
    for (let x = 0; x < width; x++) {
      if (rgba[(y * width + x) * 4 + 3] === 0) {
        buf[rowOffset + (x >> 3)] |= 0x80 >> (x & 7);
      }
    }
  }

  return buf;
}

function buildIcoBuffer(entries) {
  const header = Buffer.alloc(6);
  header.writeUInt16LE(0, 0);
  header.writeUInt16LE(1, 2);
  header.writeUInt16LE(entries.length, 4);

  const dirEntries = [];
  let offset = 6 + entries.length * 16;
  for (const entry of entries) {
    const dir = Buffer.alloc(16);
    dir.writeUInt8(entry.size >= 256 ? 0 : entry.size, 0);
    dir.writeUInt8(entry.size >= 256 ? 0 : entry.size, 1);
    dir.writeUInt8(0, 2);
    dir.writeUInt8(0, 3);
    dir.writeUInt16LE(1, 4);
    dir.writeUInt16LE(32, 6);
    dir.writeUInt32LE(entry.data.length, 8);
    dir.writeUInt32LE(offset, 12);
    dirEntries.push(dir);
    offset += entry.data.length;
  }

  return Buffer.concat([header, ...dirEntries, ...entries.map((e) => e.data)]);
}

function buildIcnsBuffer(chunks) {
  const blocks = chunks.map(({ type, data }) => {
    const head = Buffer.alloc(8);
    head.write(type, 0, 4, "ascii");
    head.writeUInt32BE(8 + data.length, 4);
    return Buffer.concat([head, data]);
  });
  const totalLen = 8 + blocks.reduce((acc, b) => acc + b.length, 0);
  const fileHead = Buffer.alloc(8);
  fileHead.write("icns", 0, 4, "ascii");
  fileHead.writeUInt32BE(totalLen, 4);
  return Buffer.concat([fileHead, ...blocks]);
}

function writeText(relPath, content) {
  const fullPath = path.join(REPO_ROOT, relPath);
  fs.mkdirSync(path.dirname(fullPath), { recursive: true });
  fs.writeFileSync(fullPath, content, "utf8");
}

function writeBin(relPath, buf) {
  const fullPath = path.join(REPO_ROOT, relPath);
  fs.mkdirSync(path.dirname(fullPath), { recursive: true });
  fs.writeFileSync(fullPath, buf);
}

async function main() {
  const masterSvg = buildMasterLogoSvg({ uid: "pinex-master", size: 1024, shape: "macos" });
  const winTileSvg = buildMasterLogoSvg({ uid: "pinex-win", size: 1024, shape: "win11" });
  const faviconSvg = buildMasterLogoSvg({ uid: "pinex-fav", size: 32, shape: "full" });
  const socialSvg = buildSocialPreviewSvg();

  writeText("src-tauri/icons/logo.svg", masterSvg);
  writeText("public/favicon.svg", faviconSvg);
  writeText("assets/social-preview.svg", socialSvg);

  const jobs = [
    // macOS ICNS + Tauri PNGs (squircle optical framing)
    { id: "mac-16", width: 16, height: 16, svg: faviconSvg },
    { id: "mac-32", width: 32, height: 32, svg: masterSvg },
    { id: "mac-64", width: 64, height: 64, svg: masterSvg },
    { id: "mac-128", width: 128, height: 128, svg: masterSvg },
    { id: "mac-256", width: 256, height: 256, svg: masterSvg },
    { id: "mac-512", width: 512, height: 512, svg: masterSvg },
    { id: "mac-1024", width: 1024, height: 1024, svg: masterSvg },
    // Windows ICO layers (Win11 framing; 16-64px DIB + 128-256px PNG)
    { id: "ico-16", width: 16, height: 16, svg: faviconSvg, wantRgba: true },
    { id: "ico-24", width: 24, height: 24, svg: faviconSvg, wantRgba: true },
    { id: "ico-32", width: 32, height: 32, svg: winTileSvg, wantRgba: true },
    { id: "ico-48", width: 48, height: 48, svg: winTileSvg, wantRgba: true },
    { id: "ico-64", width: 64, height: 64, svg: winTileSvg, wantRgba: true },
    { id: "ico-128", width: 128, height: 128, svg: winTileSvg },
    { id: "ico-256", width: 256, height: 256, svg: winTileSvg },
    // Dynamic status tray icons (macOS template + light/dark taskbar x idle/active/warn)
    { id: "tray-template", width: 44, height: 44, svg: buildTraySvg("#000000", 44, "none") },
    { id: "tray-light", width: 44, height: 44, svg: buildTraySvg("#1a1a1a", 44, "none") },
    { id: "tray-light-active", width: 44, height: 44, svg: buildTraySvg("#1a1a1a", 44, "active") },
    { id: "tray-light-warn", width: 44, height: 44, svg: buildTraySvg("#1a1a1a", 44, "warn") },
    { id: "tray-dark", width: 44, height: 44, svg: buildTraySvg("#ffffff", 44, "none") },
    { id: "tray-dark-active", width: 44, height: 44, svg: buildTraySvg("#ffffff", 44, "active") },
    { id: "tray-dark-warn", width: 44, height: 44, svg: buildTraySvg("#ffffff", 44, "warn") },
    // GitHub Social Preview raster PNG (1280x640)
    { id: "social-preview", width: 1280, height: 640, svg: socialSvg },
  ];

  const rendered = await rasterizeBatch(jobs);

  writeBin("src-tauri/icons/icon.png", rendered.get("mac-1024").png);
  writeBin("src-tauri/icons/32x32.png", rendered.get("mac-32").png);
  writeBin("src-tauri/icons/64x64.png", rendered.get("mac-64").png);
  writeBin("src-tauri/icons/128x128.png", rendered.get("mac-128").png);
  writeBin("src-tauri/icons/128x128@2x.png", rendered.get("mac-256").png);
  writeBin("src-tauri/icons/tray-template.png", rendered.get("tray-template").png);
  writeBin("src-tauri/icons/tray-light.png", rendered.get("tray-light").png);
  writeBin("src-tauri/icons/tray-light-active.png", rendered.get("tray-light-active").png);
  writeBin("src-tauri/icons/tray-light-warn.png", rendered.get("tray-light-warn").png);
  writeBin("src-tauri/icons/tray-dark.png", rendered.get("tray-dark").png);
  writeBin("src-tauri/icons/tray-dark-active.png", rendered.get("tray-dark-active").png);
  writeBin("src-tauri/icons/tray-dark-warn.png", rendered.get("tray-dark-warn").png);
  writeBin("assets/social-preview.png", rendered.get("social-preview").png);

  const icoBuf = buildIcoBuffer([
    { size: 16, data: encodeIcoBmpDib(16, 16, rendered.get("ico-16").rgba) },
    { size: 24, data: encodeIcoBmpDib(24, 24, rendered.get("ico-24").rgba) },
    { size: 32, data: encodeIcoBmpDib(32, 32, rendered.get("ico-32").rgba) },
    { size: 48, data: encodeIcoBmpDib(48, 48, rendered.get("ico-48").rgba) },
    { size: 64, data: encodeIcoBmpDib(64, 64, rendered.get("ico-64").rgba) },
    { size: 128, data: rendered.get("ico-128").png },
    { size: 256, data: rendered.get("ico-256").png },
  ]);
  writeBin("src-tauri/icons/icon.ico", icoBuf);

  let icnsSize = 0;
  if (process.platform === "darwin") {
    const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "pinex-icns-"));
    const iconsetDir = path.join(tmpDir, "Pinex.iconset");
    fs.mkdirSync(iconsetDir, { recursive: true });
    const iconsetFiles = {
      "icon_16x16.png": rendered.get("mac-16").png,
      "icon_16x16@2x.png": rendered.get("mac-32").png,
      "icon_32x32.png": rendered.get("mac-32").png,
      "icon_32x32@2x.png": rendered.get("mac-64").png,
      "icon_128x128.png": rendered.get("mac-128").png,
      "icon_128x128@2x.png": rendered.get("mac-256").png,
      "icon_256x256.png": rendered.get("mac-256").png,
      "icon_256x256@2x.png": rendered.get("mac-512").png,
      "icon_512x512.png": rendered.get("mac-512").png,
      "icon_512x512@2x.png": rendered.get("mac-1024").png,
    };
    for (const [name, buf] of Object.entries(iconsetFiles)) {
      fs.writeFileSync(path.join(iconsetDir, name), buf);
    }
    const outIcns = path.join(REPO_ROOT, "src-tauri", "icons", "icon.icns");
    execFileSync("iconutil", ["-c", "icns", "-o", outIcns, iconsetDir], {
      stdio: "inherit",
    });
    icnsSize = fs.statSync(outIcns).size;
    fs.rmSync(tmpDir, { recursive: true, force: true });
  } else {
    const icnsBuf = buildIcnsBuffer([
      { type: "ic11", data: rendered.get("mac-32").png },
      { type: "ic12", data: rendered.get("mac-64").png },
      { type: "ic07", data: rendered.get("mac-128").png },
      { type: "ic13", data: rendered.get("mac-256").png },
      { type: "ic08", data: rendered.get("mac-256").png },
      { type: "ic14", data: rendered.get("mac-512").png },
      { type: "ic09", data: rendered.get("mac-512").png },
      { type: "ic10", data: rendered.get("mac-1024").png },
    ]);
    writeBin("src-tauri/icons/icon.icns", icnsBuf);
    icnsSize = icnsBuf.length;
  }

  console.log(
    `Generated Pinex assets successfully: logo.svg, favicon.svg, 5 PNG sizes, icon.ico (${icoBuf.length} B), icon.icns (${icnsSize} B), 7 tray PNGs, social-preview.svg/.png.`,
  );
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
