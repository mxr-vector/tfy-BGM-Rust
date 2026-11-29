#!/usr/bin/env node
/**
 * Stage the ONNX Runtime binary for the current build target.
 *
 * The repository keeps per-architecture runtimes under
 * `src-tauri/resources/ort/{x64,arm64}/`. Tauri's bundle resources cannot be
 * selected by target architecture, so before each dev/build we copy only the
 * matching runtime (plus its license material) into `resources/ort/current/`,
 * which is the directory listed in `tauri.conf.json`.
 *
 * Inputs (explicit CLI flags always win):
 *   --target <rust triple> / --target-os <windows|linux> --target-arch <x64|arm64>
 *   TAURI_ENV_TARGET_TRIPLE, TFY_TARGET_TRIPLE, CARGO_BUILD_TARGET (fallbacks)
 *   host platform / architecture
 */

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const REPO_ROOT = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const ORT_ROOT = path.join(REPO_ROOT, "src-tauri", "resources", "ort");
const CURRENT = path.join(ORT_ROOT, "current");

const args = process.argv.slice(2);
const argValue = (name) => {
  const index = args.indexOf(name);
  return index >= 0 ? args[index + 1] ?? "" : "";
};

const fail = (message) => {
  process.stderr.write(`[ort] ${message}\n`);
  process.exit(1);
};

// Explicit CLI flags always win. Environment variables are only fallbacks:
// package-installer.ps1 temporarily sets TFY_TARGET_TRIPLE, and a stale value
// must never override an explicit --target for a later build.
const cliTriple = argValue("--target");
const cliOs = argValue("--target-os");
const cliArch = argValue("--target-arch");
const envTriple =
  process.env.TAURI_ENV_TARGET_TRIPLE ||
  process.env.TFY_TARGET_TRIPLE ||
  process.env.CARGO_BUILD_TARGET ||
  "";

if (cliTriple && envTriple && cliTriple !== envTriple) {
  process.stderr.write(
    `[ort] explicit --target ${cliTriple} overrides environment target ${envTriple}\n`,
  );
}

let triple = cliTriple || envTriple;
let targetOs = cliOs;
let targetArch = cliArch;

if (triple) {
  if (!targetOs) {
    targetOs = triple.includes("windows")
      ? "windows"
      : triple.includes("linux")
        ? "linux"
        : "";
  }
  if (!targetArch) {
    targetArch =
      triple.includes("aarch64") || triple.includes("arm64")
        ? "arm64"
        : triple.includes("x86_64") || triple.includes("x64")
          ? "x64"
          : "";
  }
}

if (!targetOs) {
  if (process.platform === "win32") targetOs = "windows";
  else if (process.platform === "linux") targetOs = "linux";
}

if (!targetArch) {
  targetArch = process.arch === "arm64" ? "arm64" : "x64";
}

if (targetOs !== "windows" && targetOs !== "linux") {
  fail(`unsupported target OS: ${targetOs || "(unknown)"}`);
}
if (targetArch !== "x64" && targetArch !== "arm64") {
  fail(`unsupported target arch: ${targetArch || "(unknown)"}`);
}

const library = targetOs === "windows" ? "onnxruntime.dll" : "libonnxruntime.so";
const sourceDir = path.join(ORT_ROOT, targetArch);
const libraryPath = path.join(sourceDir, library);
if (!fs.existsSync(libraryPath)) {
  fail(
    `missing ${targetArch} ONNX Runtime for ${targetOs}: ${libraryPath}. ` +
      "Add the corresponding runtime under src-tauri/resources/ort/<arch>/.",
  );
}

const licenseFiles = ["LICENSE", "ThirdPartyNotices.txt"];
for (const name of licenseFiles) {
  const file = path.join(ORT_ROOT, name);
  if (!fs.existsSync(file)) fail(`missing ${file}`);
}

fs.rmSync(CURRENT, { recursive: true, force: true });
fs.mkdirSync(CURRENT, { recursive: true });
fs.copyFileSync(libraryPath, path.join(CURRENT, library));
for (const name of licenseFiles) {
  fs.copyFileSync(path.join(ORT_ROOT, name), path.join(CURRENT, name));
}
process.stdout.write(
  `[ort] staged ${targetOs}/${targetArch} runtime + ${licenseFiles.join(", ")}\n`,
);