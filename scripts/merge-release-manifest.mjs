#!/usr/bin/env node
/**
 * Pinex Plan B Manifest Merger.
 *
 * Merges macos-updater.json (darwin-aarch64 / darwin-aarch64-app) into the
 * Draft Release latest.json and refreshes SHA256SUMS.txt with the updated
 * latest.json hash so Tauri updater verification matches GitHub Releases.
 */

import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

function parseArgs(argv) {
  const opts = { tag: "", draftDir: "", macDir: "", outDir: "" };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--tag" && argv[i + 1]) opts.tag = argv[++i];
    else if (arg === "--draft-dir" && argv[i + 1]) opts.draftDir = path.resolve(argv[++i]);
    else if (arg === "--mac-dir" && argv[i + 1]) opts.macDir = path.resolve(argv[++i]);
    else if (arg === "--out-dir" && argv[i + 1]) opts.outDir = path.resolve(argv[++i]);
    else throw new Error(`Unknown argument: ${arg}`);
  }
  if (!opts.tag || !opts.draftDir || !opts.macDir || !opts.outDir) {
    throw new Error("Usage: node scripts/merge-release-manifest.mjs --tag TAG --draft-dir DIR --mac-dir DIR --out-dir DIR");
  }
  return opts;
}

function resolveGithubRepo() {
  try {
    const url = execFileSync("git", ["remote", "get-url", "origin"], { encoding: "utf8" }).trim();
    const m = url.match(/github\.com[:/]([^/]+\/[^/.]+?)(?:\.git)?$/);
    if (m) return m[1];
  } catch {
    // Fallback below
  }
  return "Nexusyyan/pinex";
}

function sha256File(filePath) {
  return crypto.createHash("sha256").update(fs.readFileSync(filePath)).digest("hex");
}

function parseSums(filePath) {
  const map = new Map();
  if (!fs.existsSync(filePath)) return map;
  for (const line of fs.readFileSync(filePath, "utf8").split(/\r?\n/)) {
    const m = line.trim().match(/^([0-9a-fA-F]{64})\s+\*?(.+)$/);
    if (m) map.set(m[2].trim(), m[1].toLowerCase());
  }
  return map;
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  const draftLatestPath = path.join(opts.draftDir, "latest.json");
  const macUpdaterPath = path.join(opts.macDir, "macos-updater.json");

  if (!fs.existsSync(draftLatestPath)) {
    throw new Error(`Missing Draft latest.json at ${draftLatestPath}`);
  }
  if (!fs.existsSync(macUpdaterPath)) {
    throw new Error(`Missing macos-updater.json at ${macUpdaterPath}`);
  }

  const manifest = JSON.parse(fs.readFileSync(draftLatestPath, "utf8"));
  const mac = JSON.parse(fs.readFileSync(macUpdaterPath, "utf8"));
  const repo = resolveGithubRepo();
  const base = `https://github.com/${repo}/releases/download/${opts.tag}`;

  const macEntry = {
    signature: mac.signature,
    url: `${base}/${mac.file}`,
  };

  const nextPlatforms = {
    "darwin-aarch64": macEntry,
    "darwin-aarch64-app": macEntry,
    ...(manifest.platforms || {}),
  };
  manifest.platforms = nextPlatforms;

  const outLatestPath = path.join(opts.outDir, "latest.json");
  fs.writeFileSync(outLatestPath, `${JSON.stringify(manifest, null, 2)}\n`, "utf8");

  // Pinex SHA256SUMS.txt includes latest.json as well as installer/tarball/.sig files
  const outSumsPath = path.join(opts.outDir, "SHA256SUMS.txt");
  const entries = parseSums(outSumsPath);
  entries.set("latest.json", sha256File(outLatestPath));
  const sorted = [...entries.keys()].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
  const text = `${sorted.map((name) => `${entries.get(name)}  ${name}`).join("\n")}\n`;
  fs.writeFileSync(outSumsPath, text, "utf8");

  console.log(`[merge-release-manifest] Merged darwin-aarch64 into ${outLatestPath}`);
}

main();
