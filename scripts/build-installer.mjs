// Builds the desktop app with the daemon and the interface inside: setup.exe on Windows, .deb and
// .AppImage on Linux. Build apps/web first. The Mac app is made by release.sh, which also signs it.
import { execSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const bundles = { win32: "nsis", linux: "deb,appimage" }[process.platform];
if (!bundles) throw new Error("This makes the installers for Windows and Linux. Use scripts/release.sh on a Mac.");

const root = resolve(import.meta.dirname, "..");
const web = join(root, "apps", "web");
if (!existsSync(join(web, "dist", "index.html"))) throw new Error("Build the interface first: bun run build in apps/web");

const run = (command, cwd = root) => execSync(command, { cwd, stdio: "inherit" });
run("cargo build --release --locked --bin nbd");

const exe = process.platform === "win32" ? ".exe" : "";
const triple = execSync("rustc -vV", { encoding: "utf8" }).match(/^host: (.+)$/m)[1].trim();
const parts = join(web, "src-tauri", "target", "installer");
mkdirSync(parts, { recursive: true });
copyFileSync(join(process.env.CARGO_TARGET_DIR ?? join(root, "target"), "release", `nbd${exe}`), join(parts, `nbd-${triple}${exe}`));

run(`${process.platform === "win32" ? "python" : "python3"} scripts/third-party-licenses.py "${join(parts, "licenses.txt")}" ${triple}`);

// Not in tauri.conf.json: every build of the desktop app would need the daemon then.
const config = join(parts, "bundle.json");
writeFileSync(config, JSON.stringify({ bundle: { externalBin: ["target/installer/nbd"], resources: { "../dist": "dist", "target/installer/licenses.txt": "licenses.txt" } } }));
run(`node node_modules/@tauri-apps/cli/tauri.js build --ci --bundles ${bundles} --config "${config}" -- --locked`, web);
