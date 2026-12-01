// Bundles the service worker and popup into dist/, a loadable unpacked MV3 extension.
import { build } from "esbuild";
import { cpSync, rmSync } from "node:fs";

rmSync("dist", { recursive: true, force: true });
cpSync("static", "dist", { recursive: true });
await build({
  entryPoints: ["src/background.ts", "src/popup.ts"],
  outdir: "dist",
  bundle: true,
  format: "esm",
  target: "chrome125",
  logLevel: "info",
});
