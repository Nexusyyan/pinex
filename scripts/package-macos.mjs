#!/usr/bin/env node
/**
 * Pinex macOS arm64 Release Packager (Plan B local Apple Silicon builder).
 *
 * Builds (unless --skip-build) Pinex.app, signs with scripts/sign_macos_local.sh,
 * signs the Tauri updater tarball with TAURI_SIGNING_PRIVATE_KEY (provided via
 * environment or secret manager), and emits:
 *   - Pinex_{version}_aarch64.dmg
 *   - Pinex_{version}_aarch64.app.tar.gz
 *   - Pinex_{version}_aarch64.app.tar.gz.sig
 *   - macos-updater.json (consumed by scripts/merge-release-manifest.mjs)
 *   - macos-release-manifest.json
 *   - SHA256SUMS.txt
 */

import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const ROOT = path.resolve(__dirname, "..");

function parseArgs(argv) {
  const opts = {
    skipBuild: false,
    skipUpdaterSign: false,
    outDir: path.join(ROOT, "dist-release"),
    identity: process.env.PINEX_CODESIGN_IDENTITY || "",
    version: "",
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "-h" || arg === "--help") {
      console.log(
        "Usage: node scripts/package-macos.mjs [--out-dir DIR] [--version X.Y.Z] [--skip-build] [--skip-updater-sign] [--identity ID]",
      );
      process.exit(0);
    } else if (arg === "--skip-build") {
      opts.skipBuild = true;
    } else if (arg === "--skip-updater-sign") {
      opts.skipUpdaterSign = true;
    } else if (arg === "--out-dir" && argv[i + 1]) {
      opts.outDir = path.resolve(ROOT, argv[++i]);
    } else if (arg === "--identity" && argv[i + 1]) {
      opts.identity = argv[++i];
    } else if (arg === "--version" && argv[i + 1]) {
      opts.version = argv[++i].replace(/^v/, "");
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  return opts;
}

function readWorkspaceVersion() {
  const cargoToml = fs.readFileSync(path.join(ROOT, "Cargo.toml"), "utf8");
  const match = cargoToml.match(/^version\s*=\s*"([^"]+)"/m);
  if (!match) throw new Error("Could not parse version from Cargo.toml");
  const version = match[1].trim();
  const pkg = JSON.parse(fs.readFileSync(path.join(ROOT, "package.json"), "utf8"));
  const tauriConf = JSON.parse(
    fs.readFileSync(path.join(ROOT, "src-tauri", "tauri.conf.json"), "utf8"),
  );
  if (pkg.version !== version || tauriConf.version !== version) {
    throw new Error(
      `Version mismatch: Cargo.toml=${version}, package.json=${pkg.version}, tauri.conf.json=${tauriConf.version}`,
    );
  }
  return version;
}

function run(cmd, args, options = {}) {
  console.log(`[package-macos] $ ${cmd} ${args.join(" ")}`);
  execFileSync(cmd, args, { cwd: ROOT, stdio: "inherit", ...options });
}

function sha256File(filePath) {
  return crypto.createHash("sha256").update(fs.readFileSync(filePath)).digest("hex");
}

function createUlmoDmg(volname, srcDir, dmgPath) {
  const maxAttempts = 3;
  for (let attempt = 1; attempt <= maxAttempts; attempt += 1) {
    fs.rmSync(dmgPath, { force: true });
    try {
      run("hdiutil", [
        "create",
        "-volname",
        volname,
        "-srcfolder",
        srcDir,
        "-ov",
        "-format",
        "ULMO",
        dmgPath,
      ]);
      return;
    } catch (err) {
      if (attempt === maxAttempts) throw err;
      console.warn(`[package-macos] hdiutil create attempt ${attempt} failed; retrying in 2s...`);
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 2000);
    }
  }
}

function main() {
  if (process.platform !== "darwin") {
    throw new Error("scripts/package-macos.mjs must run on macOS.");
  }

  const opts = parseArgs(process.argv.slice(2));
  const version = opts.version || readWorkspaceVersion();

  if (!opts.skipUpdaterSign && !process.env.TAURI_SIGNING_PRIVATE_KEY) {
    throw new Error(
      "TAURI_SIGNING_PRIVATE_KEY is required to sign Pinex macOS updater tarball. " +
        "Provide it via your secret manager or environment, " +
        "or pass --skip-updater-sign for unsigned local smoke tests.",
    );
  }

  if (!opts.skipBuild) {
    run("pnpm", ["tauri", "build", "--bundles", "app"]);
  }

  const bundleDir = path.join(ROOT, "target", "release", "bundle", "macos");
  const appBundle = path.join(bundleDir, "Pinex.app");
  if (!fs.existsSync(appBundle)) {
    throw new Error(`Expected app bundle missing at ${appBundle}`);
  }

  const localSignScript = path.join(ROOT, "scripts", "sign_macos_local.sh");
  if (!opts.identity && fs.existsSync(localSignScript)) {
    run("bash", [localSignScript, appBundle]);
  } else {
    const id = opts.identity || "-";
    run("codesign", ["--force", "--deep", "--options", "runtime", "--sign", id, appBundle]);
    run("codesign", ["--verify", "--deep", "--strict", "--verbose=2", appBundle]);
  }

  fs.mkdirSync(opts.outDir, { recursive: true });
  const dmgName = `Pinex_${version}_aarch64.dmg`;
  const tarName = `Pinex_${version}_aarch64.app.tar.gz`;
  const sigName = `Pinex_${version}_aarch64.app.tar.gz.sig`;
  const dmgPath = path.join(opts.outDir, dmgName);
  const tarPath = path.join(opts.outDir, tarName);
  const sigPath = path.join(opts.outDir, sigName);

  fs.rmSync(dmgPath, { force: true });
  fs.rmSync(tarPath, { force: true });
  fs.rmSync(sigPath, { force: true });

  const tmpStage = fs.mkdtempSync(path.join(os.tmpdir(), "pinex-dmg-"));
  try {
    const stagedApp = path.join(tmpStage, "Pinex.app");
    run("ditto", [appBundle, stagedApp]);
    run("codesign", ["--verify", "--deep", "--strict", stagedApp]);
    fs.symlinkSync("/Applications", path.join(tmpStage, "Applications"));
    createUlmoDmg("Pinex", tmpStage, dmgPath);
  } finally {
    fs.rmSync(tmpStage, { recursive: true, force: true });
  }

  run("tar", ["-C", bundleDir, "-czf", tarPath, "Pinex.app"], {
    env: { ...process.env, COPYFILE_DISABLE: "1" },
  });

  const producedFiles = [dmgName, tarName];
  if (!opts.skipUpdaterSign) {
    run("pnpm", ["tauri", "signer", "sign", "--app-version", version, tarPath], {
      env: {
        ...process.env,
        TAURI_SIGNING_PRIVATE_KEY_PASSWORD: process.env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD || "",
      },
    });
    if (!fs.existsSync(sigPath)) {
      throw new Error(`Expected updater signature missing at ${sigPath}`);
    }
    producedFiles.push(sigName);
    const sigText = fs.readFileSync(sigPath, "utf8").trim();
    fs.writeFileSync(
      path.join(opts.outDir, "macos-updater.json"),
      `${JSON.stringify({ file: tarName, signature: sigText }, null, 2)}\n`,
      "utf8",
    );
  }

  producedFiles.sort();
  fs.writeFileSync(
    path.join(opts.outDir, "macos-release-manifest.json"),
    `${JSON.stringify({ files: producedFiles, checksum_files: producedFiles }, null, 2)}\n`,
    "utf8",
  );

  const sums = producedFiles.map((name) => `${sha256File(path.join(opts.outDir, name))}  ${name}`);
  fs.writeFileSync(path.join(opts.outDir, "SHA256SUMS.txt"), `${sums.join("\n")}\n`, "utf8");
  for (const name of producedFiles) {
    const stat = fs.statSync(path.join(opts.outDir, name));
    console.log(`[package-macos] Artifact: ${name} (${(stat.size / (1024 * 1024)).toFixed(2)} MB)`);
  }
}

main();
