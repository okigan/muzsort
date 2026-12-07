#!/usr/bin/env node
// Downloads the helper binaries muzsort ships with (Tauri "sidecars"):
//   ffmpeg  – audio extraction / MP3 encoding
//   fpcalc  – Chromaprint audio fingerprinting (for AcoustID)
// They land in src-tauri/binaries/<name>-<target-triple>[.exe], which Tauri bundles
// next to the app executable. Already-present files are kept (use --force to refresh).
//
// Sources (official / widely used, HTTPS):
//   fpcalc  https://github.com/acoustid/chromaprint/releases  (MIT/LGPL-2.1)
//   ffmpeg  Windows/Linux: https://github.com/BtbN/FFmpeg-Builds (LGPL build, sha256-verified)
//           macOS:         https://ffmpeg.martin-riedl.de (signed static build, GPL)

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const CHROMAPRINT = "1.6.2";
const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const binDir = path.join(root, "src-tauri", "binaries");
const force = process.argv.includes("--force");

function targetTriple() {
  if (process.env.TAURI_ENV_TARGET_TRIPLE) return process.env.TAURI_ENV_TARGET_TRIPLE;
  const arg = process.argv.find((a) => a.startsWith("--target="));
  if (arg) return arg.split("=")[1];
  const out = execFileSync("rustc", ["-vV"], { encoding: "utf8" });
  return /host: (\S+)/.exec(out)[1];
}

const triple = targetTriple();
const isWin = triple.includes("windows");
const isMac = triple.includes("apple-darwin");
const arm = triple.startsWith("aarch64");
const exe = isWin ? ".exe" : "";

const SOURCES = {
  fpcalc: (() => {
    const plat = isWin ? "windows-x86_64" : isMac ? (arm ? "macos-arm64" : "macos-x86_64") : arm ? "linux-arm64" : "linux-x86_64";
    const ext = isWin ? "zip" : "tar.gz";
    return {
      url: `https://github.com/acoustid/chromaprint/releases/download/v${CHROMAPRINT}/chromaprint-fpcalc-${CHROMAPRINT}-${plat}.${ext}`,
      member: `fpcalc${exe}`,
    };
  })(),
  ffmpeg: (() => {
    if (isMac) {
      return {
        url: `https://ffmpeg.martin-riedl.de/redirect/latest/macos/${arm ? "arm64" : "amd64"}/release/ffmpeg.zip`,
        member: "ffmpeg",
      };
    }
    const plat = isWin ? (arm ? "winarm64" : "win64") : arm ? "linuxarm64" : "linux64";
    const name = `ffmpeg-master-latest-${plat}-lgpl`;
    return {
      url: `https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/${name}.${isWin ? "zip" : "tar.xz"}`,
      checksums: "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/checksums.sha256",
      member: `ffmpeg${exe}`,
    };
  })(),
};

async function download(url, dest) {
  const res = await fetch(url, { redirect: "follow", headers: { "User-Agent": "muzsort-fetch-deps" } });
  if (!res.ok) throw new Error(`${url} -> HTTP ${res.status}`);
  const buf = Buffer.from(await res.arrayBuffer());
  fs.writeFileSync(dest, buf);
  return buf;
}

function findFile(dir, name) {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) {
      const r = findFile(p, name);
      if (r) return r;
    } else if (e.name === name) return p;
  }
  return null;
}

async function fetchTool(name, src) {
  const dest = path.join(binDir, `${name}-${triple}${exe}`);
  if (fs.existsSync(dest) && !force) {
    console.log(`✓ ${name}: ${path.relative(root, dest)} (already present)`);
    return;
  }
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), `muzsort-${name}-`));
  try {
    const archive = path.join(tmp, path.basename(new URL(src.url).pathname));
    console.log(`↓ ${name}: ${src.url}`);
    const buf = await download(src.url, archive);
    const sha = createHash("sha256").update(buf).digest("hex");
    if (src.checksums) {
      const sums = await (await fetch(src.checksums, { redirect: "follow" })).text();
      const line = sums.split("\n").find((l) => l.trim().endsWith(path.basename(archive)));
      if (!line || !line.startsWith(sha)) throw new Error(`checksum mismatch for ${path.basename(archive)}`);
      console.log(`  sha256 verified`);
    } else {
      console.log(`  sha256 ${sha}`);
    }
    const out = path.join(tmp, "x");
    fs.mkdirSync(out);
    // bsdtar (macOS, Windows 10+) and GNU tar both handle .tar.gz/.tar.xz; bsdtar also unzips.
    if (archive.endsWith(".zip") && !isWin && !isMac) execFileSync("unzip", ["-q", archive, "-d", out]);
    else execFileSync("tar", ["-xf", archive, "-C", out]);
    const bin = findFile(out, src.member);
    if (!bin) throw new Error(`${src.member} not found inside ${path.basename(archive)}`);
    fs.mkdirSync(binDir, { recursive: true });
    fs.copyFileSync(bin, dest);
    if (!isWin) fs.chmodSync(dest, 0o755);
    let ver = "";
    try {
      ver = " – " + execFileSync(dest, ["-version"], { encoding: "utf8" }).split("\n")[0];
    } catch {
      ver = " (not runnable on this machine – cross-target build)";
    }
    console.log(`✓ ${name}: ${path.relative(root, dest)}${ver}`);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}

console.log(`muzsort dependencies for ${triple}`);
for (const [name, src] of Object.entries(SOURCES)) {
  await fetchTool(name, src);
}
