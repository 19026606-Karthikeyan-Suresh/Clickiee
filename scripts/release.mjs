// Builds a signed Clickiee release into releases/ for the local updater.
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
const keyDir = join(homedir(), ".clickiee");
const key = join(keyDir, "updater.key");
const releaseTarget = join(root, "src-tauri", "target", "release");

function run(command, args, env = {}) {
  const result = spawnSync(command, args, { cwd: root, stdio: "inherit", shell: true, env: { ...process.env, ...env } });
  if (result.status !== 0) throw new Error(`${command} ${args.join(" ")} failed`);
}

function output(command, args) {
  const result = spawnSync(command, args, { cwd: root, encoding: "utf8", shell: true });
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
  const conf = join(root, "src-tauri", "tauri.conf.json");
  writeFileSync(conf, readFileSync(conf, "utf8").replace(/"version": "[^"]+"/, `"version": "${version}"`));
  const cargo = join(root, "src-tauri", "Cargo.toml");
  writeFileSync(cargo, readFileSync(cargo, "utf8").replace(/^version = "[^"]+"/m, `version = "${version}"`));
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

function publishRelease() {
  if (!existsSync(key)) {
    mkdirSync(keyDir, { recursive: true });
    console.log(`Creating the update signing key in ${keyDir}`);
    run("npx", ["tauri", "signer", "generate", "--ci", "-p", '""', "-w", `"${key}"`]);
  }
  const pubkey = readFileSync(`${key}.pub`, "utf8").trim();

  const current = JSON.parse(readFileSync(join(root, "package.json"), "utf8")).version;
  const version = nextVersion(current);
  const manifestPath = join(releases, "latest.json");
  const previous = existsSync(manifestPath) ? JSON.parse(readFileSync(manifestPath, "utf8")) : null;
  console.log(`Releasing Clickiee ${version} (was ${current})`);
  setVersion(version);

  run("npm", ["run", "tauri", "build"], { CLICKIEE_UPDATE_PUBKEY: pubkey, CLICKIEE_UPDATE_DIR: releases });

  const bundle = join(releaseTarget, "bundle", "nsis");
  const installerName = `Clickiee_${version}_x64-setup.exe`;
  const built = join(bundle, installerName);
  if (!existsSync(built)) throw new Error(`The build did not produce ${installerName}`);
  run("npx", ["tauri", "signer", "sign", "-f", `"${key}"`, "-p", '""', `"${built}"`]);

  copyFileSync(built, join(releases, installerName));
  copyFileSync(`${built}.sig`, join(releases, `${installerName}.sig`));
  const sha256 = createHash("sha256").update(readFileSync(join(releases, installerName))).digest("hex");
  const commit = output("git", ["rev-parse", "HEAD"]);
  const manifest = { version, installer: installerName, sha256, notes: notesSince(previous?.commit), commit };
  // Write the manifest last and atomically, so a running Clickiee never sees it
  // before the installer and signature are in place.
  writeFileSync(`${manifestPath}.tmp`, JSON.stringify(manifest, null, 2));
  renameSync(`${manifestPath}.tmp`, manifestPath);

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

// Release builds share version files, build output, and one manifest.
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
  publishRelease();
} finally {
  closeSync(lock);
  rmSync(lockPath);
}
