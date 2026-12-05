// Bundles the service worker, popup, side panel, welcome and options pages into dist/, a loadable unpacked MV3 extension.
import { build } from "esbuild";
import { cpSync, mkdirSync, rmSync } from "node:fs";

rmSync("dist", { recursive: true, force: true });
cpSync("static", "dist", { recursive: true });
// Literata 600, Latin subset, for the popup wordmark only; the OFL travels with it.
const literata = "node_modules/@fontsource/literata";
mkdirSync("dist/fonts");
cpSync(`${literata}/files/literata-latin-600-normal.woff2`, "dist/fonts/literata-latin-600-normal.woff2");
cpSync(`${literata}/LICENSE`, "dist/fonts/OFL.txt");
await build({
  entryPoints: ["src/background.ts", "src/popup.ts", "src/sidepanel.ts", "src/welcome.ts", "src/options.ts"],
  outdir: "dist",
  bundle: true,
  format: "esm",
  target: "chrome125",
  logLevel: "info",
});
