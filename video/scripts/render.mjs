// Renders the demo video from a footage folder (see src/footage.ts):
//   .cache/demo/druzhe.mp4  1920×1080, 30 fps, for presentations
//   docs/druzhe.webp        1280×720, 15 fps, looped, ≤ 6 MB, for the README
// Footage: $DEMO_FOOTAGE, else the newest .cache/demo/<run>/ with a manifest.json, else the
// placeholder (built on demand). `--studio` opens Remotion Studio on the same footage instead;
// `--frames=a-b` renders only that range to out/preview.mp4 and skips the WebP.
import { execFileSync, spawnSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const video = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const repo = resolve(video, "..");
const out = join(video, "out");
const MP4 = join(repo, ".cache/demo/druzhe.mp4");
const WEBP = join(repo, "docs/druzhe.webp");
const WEBP_MAX = 6 * 1024 * 1024;
const args = process.argv.slice(2);
const studio = args.includes("--studio");
const frames = args.find((a) => a.startsWith("--frames="))?.slice(9);

const run = (cmd, argv, opts = {}) => {
  const r = spawnSync(cmd, argv, { stdio: "inherit", cwd: video, ...opts });
  if (r.status !== 0) throw new Error(`${cmd} ${argv.join(" ")} exited with ${r.status}`);
};

function footageDir() {
  if (process.env.DEMO_FOOTAGE) return resolve(process.env.DEMO_FOOTAGE);
  const demo = join(repo, ".cache/demo");
  const runs = existsSync(demo)
    ? readdirSync(demo).map((d) => join(demo, d)).filter((d) => existsSync(join(d, "manifest.json"))).sort()
    : [];
  if (runs.length > 0) return runs.at(-1);
  const placeholder = join(out, "placeholder");
  if (!existsSync(join(placeholder, "manifest.json"))) run("node", ["scripts/placeholder.mjs"]);
  return placeholder;
}

// Public dir: the footage under footage/, an MP4 turned into frames.
const src = footageDir();
console.log(`→ footage: ${src}`);
const pub = join(out, "public");
rmSync(pub, { recursive: true, force: true });
mkdirSync(pub, { recursive: true });
cpSync(src, join(pub, "footage"), { recursive: true });
const footage = JSON.parse(readFileSync(join(src, "manifest.json"), "utf8"));
if (!footage.frames?.length) {
  if (!footage.video) throw new Error(`${src}/manifest.json has neither frames nor video`);
  const dir = join(pub, "footage/_frames");
  mkdirSync(dir);
  run("ffmpeg", ["-loglevel", "error", "-i", join(src, footage.video), "-vf", "fps=30", join(dir, "%05d.png")]);
  footage.frames = readdirSync(dir).sort().map((f, i) => ({ file: `_frames/${f}`, t: i / 30 }));
}
const props = join(out, "props.json");
writeFileSync(props, JSON.stringify({ footage }));

const remotion = join(video, "node_modules/.bin/remotion");
const common = ["--props", props, "--public-dir", pub];
if (studio) {
  run(remotion, ["studio", "src/index.ts", ...common]);
  process.exit(0);
}

const target = frames ? join(out, "preview.mp4") : MP4;
mkdirSync(dirname(target), { recursive: true });
// nice: renders take every core; keep the machine usable.
run("nice", ["-n", "15", remotion, "render", "src/index.ts", "Druzhe", target, ...common,
  "--codec", "h264", "--crf", "16", "--pixel-format", "yuv420p", ...(frames ? ["--frames", frames] : [])]);
console.log(`→ ${target}`);
if (frames) process.exit(0);

// WebP: 15 fps frames at 1280×720, then the best quality that fits the size budget.
const still = join(out, "webp");
rmSync(still, { recursive: true, force: true });
mkdirSync(still, { recursive: true });
run("ffmpeg", ["-loglevel", "error", "-i", MP4, "-vf", "fps=15,scale=1280:720:flags=lanczos", join(still, "%05d.png")]);
const pngs = readdirSync(still).sort().map((f) => join(still, f));
mkdirSync(dirname(WEBP), { recursive: true });
for (const q of [80, 72, 64, 56, 48, 40]) {
  execFileSync("nice", ["-n", "15", "img2webp", "-loop", "0", "-lossy", "-q", String(q), "-m", "4", "-d", "67", ...pngs, "-o", WEBP]);
  const size = statSync(WEBP).size;
  console.log(`→ ${WEBP}: q${q}, ${(size / 1048576).toFixed(2)} MB, ${pngs.length} frames`);
  if (size <= WEBP_MAX) break;
  if (q === 40) throw new Error("docs/druzhe.webp is over 6 MB even at q40");
}
