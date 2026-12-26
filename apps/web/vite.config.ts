import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { promisify } from "node:util";
import { brotliCompress } from "node:zlib";
import { defineConfig, type Plugin } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

/** Lets the text size setting reach every font size, without a variable in each class. */
const scalableText = {
  postcssPlugin: "scalable-text",
  Declaration(rule: { prop: string; value: string }) {
    if (rule.prop === "font-size" && /^(?:[\d.]+px|var\(--text-[\w-]+\))$/.test(rule.value)) rule.value = `calc(${rule.value} * var(--nb-text, 1))`;
  },
};

/** Another device gets these. The daemon could only compress them quickly, which leaves them a third larger. */
const packed: Plugin = {
  name: "packed",
  apply: "build",
  async writeBundle({ dir }, files) {
    const names = Object.keys(files).filter((name) => /\.(js|css)$/.test(name));
    await Promise.all(names.map(async (name) => {
      const file = join(dir!, name);
      await writeFile(`${file}.br`, await promisify(brotliCompress)(await readFile(file)));
    }));
  },
};

/** What an update of NB Code leaves as it is, so that a device loads it only once. */
const LIBRARIES = /node_modules\/(react|react-dom|scheduler)\//;

export default defineConfig({
  plugins: [react(), tailwindcss(), packed],
  build: { rollupOptions: { output: { manualChunks: (id) => (LIBRARIES.test(id) ? "react" : undefined) } } },
  css: { postcss: { plugins: [scalableText] } },
  server: {
    // A demo gets the same page side as the browser of the daemon.
    fs: { allow: [".", "../../crates/nb-providers/src"] },
    proxy: {
      "/api": {
        target: "http://127.0.0.1:7337",
        changeOrigin: false,
      },
    },
  },
});
