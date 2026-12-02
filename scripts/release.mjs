// Builds and signs Clickiee releases for the local updater or GitHub Releases.
//
//   npm run release                 bump the patch version, build, sign, publish
//   npm run release -- --version 0.2.0
//
// The signing key lives outside the repository in %USERPROFILE%\.clickiee
// (created on first run). Installed copies of Clickiee built by this script
// watch releases/ and install a newer signed installer when idle.

import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { closeSync, copyFileSync, existsSync, mkdirSync, openSync, readdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const releases = join(root, "releases");
const githubAssets = join(releases, "github");
const keyDir = join(homedir(), ".clickiee");
const key = join(keyDir, "updater.key");
const releaseTarget = join(resolve(root, "src-tauri", process.env.CARGO_TARGET_DIR || "target"), "release");

function tauri(args, env = {}) {
  const result = spawnSync(process.execPath, [process.env.npm_execpath, "run", "tauri", "--", ...args], {
    cwd: root, stdio: "inherit", env: { ...process.env, ...env },
  });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error(`Tauri ${args[0]} failed`);
}

function output(command, args) {
  const result = spawnSync(command, args, { cwd: root, encoding: "utf8" });
  return result.status === 0 ? result.stdout.trim() : "";
}

function nextVersion(current) {
  const flag = process.argv.indexOf("--version");
  if (flag !== -1) {
    const requested = process.argv[flag + 1];
    if (!/^\d+\.\d+\.\d+$/.test(requested ?? "")) throw new Error("--version needs a version like 0.2.0");
    return requested;
  }
  const [major, minor, patch] = current.split(".").map(Number);
  return `${major}.${minor}.${patch + 1}`;
}

function setVersion(version) {
  const pkg = join(root, "package.json");
  writeFileSync(pkg, readFileSync(pkg, "utf8").replace(/"version": "[^"]+"/, `"version": "${version}"`));
  const npmLock = join(root, "package-lock.json");
  const lock = JSON.parse(readFileSync(npmLock, "utf8"));
  lock.version = lock.packages[""].version = version;
  writeFileSync(npmLock, `${JSON.stringify(lock, null, 2)}\n`);
  const conf = join(root, "src-tauri", "tauri.conf.json");
  writeFileSync(conf, readFileSync(conf, "utf8").replace(/"version": "[^"]+"/, `"version": "${version}"`));
  const cargo = join(root, "src-tauri", "Cargo.toml");
  writeFileSync(cargo, readFileSync(cargo, "utf8").replace(/^version = "[^"]+"/m, `version = "${version}"`));
  const cargoLock = join(root, "src-tauri", "Cargo.lock");
  writeFileSync(cargoLock, readFileSync(cargoLock, "utf8").replace(
    /(\[\[package\]\]\r?\nname = "clickiee"\r?\n)version = "[^"]+"/,
    (_, packageHeader) => `${packageHeader}version = "${version}"`,
  ));
}

function githubVersion(tag) {
  if (!/^v(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$/.test(tag ?? "")) {
    throw new Error("GitHub releases require a stable version tag like v0.1.7.");
  }
  return tag.slice(1);
}

function installerPath(version) {
  return join(releaseTarget, "bundle", "nsis", `Clickiee_${version}_x64-setup.exe`);
}

function notesSince(previous) {
  const range = previous ? [`${previous}..HEAD`] : ["-n", "5"];
  return output("git", ["log", ...range, "--format=%s"]).split("\n").filter(Boolean).slice(0, 20).join("\n");
}

function removeBuildFile(file) {
  try {
    rmSync(file, { force: true });
  } catch (error) {
    console.warn(`Could not remove ${file}: ${error.message}`);
  }
}

function pruneInstallers(folder, version, removePublishedVersion) {
  for (const entry of readdirSync(folder, { withFileTypes: true })) {
    const match = /^Clickiee_(\d+\.\d+\.\d+)_x64-setup\.exe(?:\.sig)?$/.exec(entry.name);
    if (!entry.isFile() || !match) continue;
    const ordering = match[1].localeCompare(version, "en", { numeric: true });
    if (ordering < 0 || (ordering === 0 && removePublishedVersion)) {
      removeBuildFile(join(folder, entry.name));
    }
  }
}

function publishLocalRelease() {
  if (!existsSync(key)) {
    mkdirSync(keyDir, { recursive: true });
    console.log(`Creating the update signing key in ${keyDir}`);
    tauri(["signer", "generate", "--ci", "-p", "", "-w", key]);
  }
  const pubkey = readFileSync(`${key}.pub`, "utf8").trim();

  const current = JSON.parse(readFileSync(join(root, "package.json"), "utf8")).version;
  const version = nextVersion(current);
  const manifestPath = join(releases, "latest.json");
  const previous = existsSync(manifestPath) ? JSON.parse(readFileSync(manifestPath, "utf8")) : null;
  console.log(`Releasing Clickiee ${version} (was ${current})`);
  setVersion(version);

  tauri(["build"], { CLICKIEE_UPDATE_PUBKEY: pubkey, CLICKIEE_UPDATE_DIR: releases, CLICKIEE_UPDATE_REPO: undefined });
  const installerName = signRelease(releases, version, ["-f", key, "-p", ""], notesSince(previous?.commit));

  const bundle = join(releaseTarget, "bundle", "nsis");
  // The manifest and its signed installer are in place. Remove superseded
  // releases and the redundant copies produced by this build.
  pruneInstallers(releases, version, false);
  pruneInstallers(bundle, version, true);
  removeBuildFile(join(releaseTarget, "clickiee.exe"));
  removeBuildFile(join(releaseTarget, "deps", "clickiee.exe"));

  console.log(`\nPublished ${installerName} to ${releases}`);
  console.log("Running copies of Clickiee will install it within a minute once idle.");
  console.log("Commit the version bump when you're happy with the release.");
}

function signRelease(folder, version, keyArgs, notes) {
  const installer = `Clickiee_${version}_x64-setup.exe`;
  const built = installerPath(version);
  if (!existsSync(built)) throw new Error(`The build did not produce ${installer}`);
  tauri(["signer", "sign", ...keyArgs, "--app-version", version, built]);

  mkdirSync(folder, { recursive: true });
  copyFileSync(built, join(folder, installer));
  copyFileSync(`${built}.sig`, join(folder, `${installer}.sig`));
  const sha256 = createHash("sha256").update(readFileSync(built)).digest("hex");
  const commit = output("git", ["rev-parse", "HEAD"]);
  const manifest = { version, installer, sha256, notes, commit };
  const manifestPath = join(folder, "latest.json");
  // Publish the manifest only after the installer and signature are in place.
  writeFileSync(`${manifestPath}.tmp`, JSON.stringify(manifest, null, 2));
  renameSync(`${manifestPath}.tmp`, manifestPath);
  return installer;
}

function githubRelease(mode, tag) {
  const version = githubVersion(tag);
  if (mode === "--github-build") {
    const { CLICKIEE_UPDATE_PUBKEY: pubkey, CLICKIEE_UPDATE_REPO: repository } = process.env;
    if (!pubkey?.trim() || !/^[\w.-]+\/[\w.-]+$/.test(repository ?? "")) {
      throw new Error("Set CLICKIEE_UPDATE_PUBKEY and CLICKIEE_UPDATE_REPO for a GitHub build.");
    }
    setVersion(version);
    tauri(["build", "--", "--locked"]);
  } else {
    const privateKey = process.env.TAURI_SIGNING_PRIVATE_KEY?.trim();
    if (!privateKey) {
      throw new Error("Set the TAURI_SIGNING_PRIVATE_KEY secret before signing a GitHub release.");
    }
    process.env.TAURI_SIGNING_PRIVATE_KEY = privateKey;
    signRelease(githubAssets, version, [], notesSince());
  }
}

// Release builds share version files and installer output.
mkdirSync(releases, { recursive: true });
const lockPath = join(releases, ".publish.lock");
let lock;
try {
  lock = openSync(lockPath, "wx");
} catch (error) {
  if (error.code !== "EEXIST") throw error;
  throw new Error(`A Clickiee release is already running. If it was interrupted, remove ${lockPath} once it has exited.`);
}
try {
  const [, , mode, tag] = process.argv;
  if (mode === "--github-build" || mode === "--github-sign") {
    githubRelease(mode, tag);
  } else {
    publishLocalRelease();
  }
} finally {
  closeSync(lock);
  rmSync(lockPath);
}
