// Draws the icons of the app from the NB logo in `apps/web/public/favicon.svg`. Run `node scripts/icons.mjs` after changing
// that file. `favicon.ico` and the drawings of the menu bar and the badge have no tile of this shape and stay as they are.
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const web = join(import.meta.dirname, "../apps/web");
const at = (...path) => join(web, "public", ...path);
const logo = readFileSync(at("favicon.svg"), "utf8");
const rounded = 'rx="112"';
if (!logo.includes(rounded)) throw new Error(`favicon.svg no longer has a tile with ${rounded}`);

const work = mkdtempSync(join(tmpdir(), "nb-icons-"));
const draw = (name, svg, ...sizes) => {
  writeFileSync(join(work, `${name}.svg`), svg);
  execFileSync(join(web, "node_modules/.bin/tauri"), ["icon", join(work, `${name}.svg`), "-o", join(work, name), ...sizes.flatMap((size) => ["-p", size])], { stdio: "pipe" });
  return (file) => join(work, name, file);
};
try {
  // A phone cuts the corners itself, so the tile fills the whole square.
  const phone = draw("phone", logo.replace(rounded, ""), "180", "192", "512");
  copyFileSync(phone("180x180.png"), at("apple-touch-icon.png"));
  for (const size of [192, 512]) copyFileSync(phone(`${size}x${size}.png`), at(`icon-${size}.png`));

  // On a Mac the tile leaves a margin of 100 in 1024.
  const app = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">${logo.replace("<svg ", '<svg x="100" y="100" width="824" height="824" ').replace(rounded, 'rx="126"')}</svg>`;
  const desktop = draw("desktop", app);
  const icons = join(web, "src-tauri/icons");
  for (const icon of readdirSync(icons).filter((name) => !name.startsWith("menu-bar"))) copyFileSync(desktop(icon), join(icons, icon));
} finally {
  rmSync(work, { recursive: true });
}
