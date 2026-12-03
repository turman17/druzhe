import React from "react";
import { Easing, Img, interpolate, staticFile } from "remotion";
import { C, FPS, MONO } from "../theme";
import { FOOTAGE_DIR, Footage, Point, Segment } from "../footage";

const src = (file: string) => staticFile(`${FOOTAGE_DIR}/${file}`);

/** The frame on screen at source time `t`: the last one painted by then. */
export function frameAt(footage: Footage, t: number) {
  // The render script turns a `video` into frames, so there are always frames here.
  const frames = footage.frames!;
  let lo = 0;
  let hi = frames.length - 1;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (frames[mid].t <= t) lo = mid;
    else hi = mid - 1;
  }
  return frames[lo];
}

/** The page at source time `t`: the last frame painted by then, or the video at that time. */
export const PageAt: React.FC<{ footage: Footage; t: number }> = ({ footage, t }) => (
  <Img src={src(frameAt(footage, t).file)} style={{ width: footage.width, height: footage.height, display: "block" }} />
);

export type Cam = Point & { zoom: number };

const ease = Easing.bezier(0.45, 0, 0.2, 1);
const clamp = { extrapolateLeft: "clamp", extrapolateRight: "clamp" } as const;

/** Seconds `seg` plays for at 1×: its kept parts, else all of it. */
export const playLength = (seg: Segment) =>
  seg.keep ? seg.keep.reduce((a, r) => a + r.to - r.from, 0) : seg.to - seg.from;

/** Source time at scene frame `frame` when `seg` is played over `frames`. */
export function sourceAt(seg: Segment, frame: number, frames: number) {
  if (!seg.keep) return interpolate(frame, [0, frames], [seg.from, seg.to], { extrapolateRight: "clamp" });
  let left = (Math.min(frame, frames) / frames) * playLength(seg);
  for (const r of seg.keep) {
    if (left <= r.to - r.from) return r.from + left;
    left -= r.to - r.from;
  }
  return seg.keep.at(-1)!.to;
}

/** Scene frame at which source time `t` plays; a time that was cut maps to the cut. */
export function frameOf(seg: Segment, t: number, frames: number) {
  if (!seg.keep) return ((t - seg.from) / (seg.to - seg.from)) * frames;
  let at = 0;
  for (const r of seg.keep) {
    if (t < r.from) break;
    at += Math.min(t, r.to) - r.from;
  }
  return (at / playLength(seg)) * frames;
}

/** Frames a zoom takes to ease in or out (0.7 s). */
const EASE = Math.round(0.7 * FPS);

/** Camera at scene frame `frame`: the whole page, or the scene's one zoom, eased in, held
 *  still and eased out. A zoom already on when the scene starts, or still on when it ends,
 *  carries across the cut. */
export function camera(footage: Footage, seg: Segment, frame: number, frames: number): Cam {
  const whole: Cam = { x: footage.width / 2, y: footage.height / 2, zoom: 1 };
  const z = footage.zooms.find((z) => z.from < seg.to && z.to > seg.from);
  if (!z) return whole;
  const a = z.from < seg.from ? -EASE : frameOf(seg, z.from, frames);
  const b = frameOf(seg, z.to, frames);
  const p = interpolate(frame, [a, a + EASE], [0, 1], { ...clamp, easing: ease })
    * (z.to >= seg.to ? 1 : 1 - interpolate(frame, [b - EASE, b], [0, 1], { ...clamp, easing: ease }));
  return lerpCam(whole, z, p);
}

export function lerpCam(a: Cam, b: Cam, p: number): Cam {
  return { x: a.x + (b.x - a.x) * p, y: a.y + (b.y - a.y) * p, zoom: a.zoom + (b.zoom - a.zoom) * p };
}

/** Page content `w`×`h` on screen, looking at `cam`, never past the page's edges. */
export const Camera: React.FC<{
  footage: Footage;
  cam: Cam;
  w: number;
  h: number;
  children: React.ReactNode;
}> = ({ footage, cam, w, h, children }) => {
  const s = (w / footage.width) * cam.zoom;
  const tx = Math.min(0, Math.max(w - footage.width * s, w / 2 - cam.x * s));
  const ty = Math.min(0, Math.max(h - footage.height * s, h / 2 - cam.y * s));
  return (
    <div style={{ width: w, height: h, overflow: "hidden", position: "relative", background: "#fff" }}>
      <div style={{
        position: "absolute", left: 0, top: 0, transformOrigin: "0 0",
        transform: `translate(${tx}px, ${ty}px) scale(${s})`,
      }}>{children}</div>
    </div>
  );
};

/** A plain browser window: the content and a slim bar with the address. */
export const Browser: React.FC<{ url: string; w: number; h: number; children: React.ReactNode }> = ({
  url, w, h, children,
}) => (
  <div style={{
    width: w, borderRadius: 14, overflow: "hidden", background: C.ink2,
    boxShadow: `0 0 0 1px ${C.line}, 0 30px 80px rgba(0,0,0,.45)`,
  }}>
    <div style={{ height: 44, display: "flex", alignItems: "center", gap: 16, padding: "0 18px" }}>
      <div style={{ display: "flex", gap: 8 }}>
        {["#3A4A48", "#3A4A48", "#3A4A48"].map((c, i) => (
          <span key={i} style={{ width: 12, height: 12, borderRadius: 6, background: c }} />
        ))}
      </div>
      <div style={{
        flex: 1, maxWidth: 720, margin: "0 auto", height: 32, borderRadius: 16, background: C.ink,
        display: "flex", alignItems: "center", padding: "0 14px",
        font: `400 19px/1 ${MONO}`, color: C.muted,
      }}>{url}</div>
      <div style={{ width: 52 }} />
    </div>
    <div style={{ width: w, height: h }}>{children}</div>
  </div>
);
