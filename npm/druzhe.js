#!/usr/bin/env node
const { spawnSync } = require("child_process");
const { existsSync } = require("fs");
const { homedir } = require("os");
const path = require("path");

const version = require("../package.json").version;
// Bare interactive npx keeps the shared install; other release launches use the pinned cache.
const pinned = version !== "0.0.0" && !(process.argv.length === 2 && process.stdin.isTTY && process.stdout.isTTY);
const dir = pinned
  ? path.join(process.env.XDG_CACHE_HOME || path.join(homedir(), ".cache"), "druzhe", "npm", version)
  : process.env.BIN_DST || path.join(homedir(), ".local", "bin");
const bin = path.join(dir, "druzhe");
const env = pinned
  ? {
      ...process.env,
      BIN_DST: dir,
      DRUZHE_VERSION: `v${version}`,
      DRUZHE_FROM_SOURCE: "0",
      DRUZHE_INSTALL_BINARY_ONLY: "1",
      DRUZHE_PINNED_BY: "npm",
    }
  : process.env;

function run(cmd, args, stdio, env = process.env) {
  const { status, error } = spawnSync(cmd, args, { stdio, env });
  if (error) console.error(error.message);
  return status ?? 1;
}

if (!existsSync(bin)) {
  if (process.platform !== "darwin" && process.platform !== "linux") {
    console.error(
      `druzhe ships macOS and Linux binaries only (this is ${process.platform}); on Windows use WSL.\n` +
        "Homebrew and curl | sh: https://github.com/turman17/browser-agent#install",
    );
    process.exit(1);
  }
  // Closed stdin keeps install.sh from launching `druzhe setup` itself; the hand-off below opens the dashboard.
  // stdout is the MCP channel under `npx druzhe serve`, so installer output goes to stderr.
  const installEnv = { ...env, DRUZHE_VERSION: env.DRUZHE_VERSION || `v${version}` };
  const status = run("sh", [path.join(__dirname, "..", "install.sh")], ["ignore", 2, 2], installEnv);
  if (status !== 0) process.exit(status);
}
process.exit(run(bin, process.argv.slice(2), "inherit", env));
