// Builds the desktop app with the daemon and the interface inside: setup.exe on Windows, .deb and
// .AppImage on Linux, also copied under the names a release has. Build apps/web first. The Mac app is made by
// release.sh, which also signs it.
import { execFileSync, execSync } from "node:child_process";
import { createHash } from "node:crypto";
import { chmodSync, copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";

const bundles = { win32: "nsis", linux: "deb,appimage" }[process.platform];
if (!bundles) throw new Error("This makes the installers for Windows and Linux. Use scripts/release.sh on a Mac.");

const root = resolve(import.meta.dirname, "..");
const web = join(root, "apps", "web");
const exe = process.platform === "win32" ? ".exe" : "";
const system = exe ? "windows" : "linux";
const browser = process.env.NB_BROWSER_PROGRAM;
const checksum = (path) => createHash("sha256").update(readFileSync(path)).digest("hex");
const engine = readFileSync(join(root, "crates/nb-providers/src/browser_engine.rs"), "utf8");
const approved = engine.match(new RegExp(`^ +\\("${system}", "([a-f0-9]{64})"\\),`, "m"))?.[1];
if (browser) {
  const sum = checksum(browser);
  if (sum !== approved) throw new Error(`NB Code's checks have not passed with this NB Browser on ${system}: ${sum}`);
} else if (approved) {
  throw new Error(`Set NB_BROWSER_PROGRAM to the checked NB Browser for ${system}.`);
}
if (!existsSync(join(web, "dist", "index.html"))) throw new Error("Build the interface first: bun run build in apps/web");

// The same as in release.sh. Error messages in the programs name source files: without the shorter paths they would
// show the builder's home folder.
const { productName, version } = JSON.parse(readFileSync(join(web, "src-tauri", "tauri.conf.json"), "utf8"));
const git = (command) => execSync(`git ${command}`, { cwd: root, encoding: "utf8", env: { ...process.env, TZ: "UTC" } }).trim();
process.env.NB_BUILD_SHA ||= git("rev-parse --short=9 HEAD");
process.env.NB_BUILD_TIME ||= git("log -1 --format=%cd --date=format-local:%Y-%m-%dT%H:%M:%SZ");
const folders = [[root, "nb-code"], [process.env.CARGO_HOME ?? join(homedir(), ".cargo"), "cargo"]];
process.env.CARGO_ENCODED_RUSTFLAGS ||= folders
  .map(([from, to]) => `--remap-path-prefix=${from}=${to}`)
  .join("\x1f");
const build = { sha: process.env.NB_BUILD_SHA, built_at: process.env.NB_BUILD_TIME, version };
writeFileSync(join(web, "dist", "nb-build.json"), `${JSON.stringify(build, null, 2)}\n`);

const run = (command, cwd = root) => execSync(command, { cwd, stdio: "inherit" });
run("cargo build --release --locked --bin nbd");

const triple = execSync("rustc -vV", { encoding: "utf8" }).match(/^host: (.+)$/m)[1].trim();
const parts = join(web, "src-tauri", "target", "installer");
mkdirSync(parts, { recursive: true });
copyFileSync(join(process.env.CARGO_TARGET_DIR ?? join(root, "target"), "release", `nbd${exe}`), join(parts, `nbd-${triple}${exe}`));
const externalBin = ["target/installer/nbd"];
if (browser) {
  const staged = join(parts, `blood-browser-${triple}${exe}`);
  copyFileSync(browser, staged);
  if (!exe) chmodSync(staged, 0o755);
  if (checksum(staged) !== approved) throw new Error("NB_BROWSER_PROGRAM changed during the build.");
  externalBin.push("target/installer/blood-browser");
}

run(`${process.platform === "win32" ? "python" : "python3"} scripts/third-party-licenses.py "${join(parts, "licenses.txt")}" ${triple}`);

// Not in tauri.conf.json: every build of the desktop app would need the daemon then.
const config = join(parts, "bundle.json");
writeFileSync(config, JSON.stringify({ bundle: { externalBin, resources: { "../dist": "dist", "target/installer/licenses.txt": "licenses.txt" } } }));
run(`node node_modules/@tauri-apps/cli/tauri.js build --ci --bundles ${bundles} --config "${config}" -- --locked`, web);

const bundle = join(process.env.CARGO_TARGET_DIR ?? join(web, "src-tauri", "target"), "release", "bundle");
const sidecar = join(bundle, "..", `blood-browser${exe}`);
if (browser && checksum(sidecar) !== approved) throw new Error("The bundled NB Browser is not the one that passed the checks.");
// The names under which they are downloaded, the same for every version: the version is in the release's address.
const appImage = `appimage/${productName}_${version}_amd64.AppImage`;
const names = {
  win32: [[`nsis/NB Code_${version}_x64-setup.exe`, "NB-Code-windows-x64-setup.exe"]],
  linux: [
    [appImage, "NB-Code-linux-x64.AppImage"],
    [`deb/NB Code_${version}_amd64.deb`, "NB-Code-linux-x64.deb"],
  ],
}[process.platform];
// Compilers write paths with either slash, twice where it is escaped, and Windows takes capitals and small letters for the same.
const alike = (bytes) => bytes.toString("latin1").replace(/[\\/]+/g, "/").toLowerCase();
// A folder right below the root, such as /root in a container, names nobody, and programs have such names for other reasons.
const telling = [...folders.map(([from]) => from), homedir()].filter((folder) => dirname(dirname(folder)) !== dirname(folder));
for (const program of [join(parts, `nbd-${triple}${exe}`), join(bundle, "..", `nb-code-desktop${exe}`)]) {
  const text = alike(readFileSync(program));
  const told = telling.find((folder) => text.includes(alike(Buffer.from(folder))));
  if (told) throw new Error(`${program} has "${told}" in it, a folder of this computer. Don't publish it.`);
}
if (process.arch === "x64") {
  if (browser && system === "linux") {
    // linuxdeploy sets the RPATH of every executable in usr/bin. Restore the checked file and repeat
    // only its final packing step, using the same AppDir and output plugin as Tauri.
    const appDir = join(bundle, "appimage", `${productName}.AppDir`);
    const inside = join(appDir, "usr/bin/blood-browser");
    if (checksum(inside) !== approved) {
      copyFileSync(sidecar, inside);
      chmodSync(inside, 0o755);
      if (checksum(inside) !== approved) throw new Error("NB Browser changed before packing the AppImage.");
      const plugin = join(bundle, "appimage/tools/linuxdeploy-plugin-appimage.AppImage");
      execFileSync(plugin, ["--appimage-extract-and-run", "--appdir", appDir], {
        env: { ...process.env, ARCH: "x86_64", LDAI_OUTPUT: join(bundle, appImage) },
        stdio: "inherit",
      });
    }
  }
  mkdirSync(join(bundle, "release"), { recursive: true });
  for (const [made, name] of names) copyFileSync(join(bundle, made), join(bundle, "release", name));
  console.log(`For a release: ${join(bundle, "release")}`);
}
