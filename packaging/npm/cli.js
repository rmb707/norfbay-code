#!/usr/bin/env node
// `npx nb-code`: runs the installer of this version, which downloads the release for this computer, checks it
// against the checksum written into the installer, installs it and opens it.
const { spawnSync } = require("node:child_process");
const { join } = require("node:path");

const [command, args] =
  process.platform === "win32"
    ? ["powershell.exe", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", join(__dirname, "install.ps1")]]
    : ["sh", [join(__dirname, "install.sh"), "--start", ...process.argv.slice(2)]];
const run = spawnSync(command, args, { stdio: "inherit", env: { ...process.env, NB_CODE_START: "1" } });
if (run.error) console.error(run.error.message);
process.exit(run.status ?? 1);
