import React from "react";
import { Easing, Img, interpolate, staticFile } from "remotion";
import { C, MONO } from "../theme";
import { FOOTAGE_DIR, Footage, Point } from "../footage";

const src = (file: string) => staticFile(`${FOOTAGE_DIR}/${file}`);

/** The page at source time `t`: the last frame painted by then, or the video at that time. */
export const PageAt: React.FC<{ footage: Footage; t: number }> = ({ footage, t }) => {
  const { frames, width, height } = footage;
  // The render script turns a `video` into frames, so there are always frames here.
  let lo = 0;
  let hi = frames!.length - 1;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (frames![mid].t <= t) lo = mid;
    else hi = mid - 1;
  }
  return <Img src={src(frames![lo].file)} style={{ width, height, display: "block" }} />;
};

export type Cam = Point & { zoom: number };

const ease = Easing.bezier(0.45, 0, 0.2, 1);

/** Camera at source time `t`: eases from one focus point to the next, arriving just as the
 *  cursor does. `wide` starts the shot on the whole page. */
export function camera(footage: Footage, from: number, t: number, wide: boolean): Cam {
  const whole: Cam = { x: footage.width / 2, y: footage.height / 2, zoom: 1 };
  const keys = footage.focus.map((f) => ({ ...f, zoom: f.zoom ?? 1.5 }));
  const before = keys.filter((k) => k.t <= from).pop();
  let cam: Cam = wide || !before ? whole : before;
  for (const k of keys.filter((k) => k.t > from)) {
    const p = interpolate(t, [k.t - 0.8, k.t + 0.25], [0, 1], {
      extrapolateLeft: "clamp", extrapolateRight: "clamp", easing: ease,
    });
    if (p === 0) break;
    cam = {
      x: cam.x + (k.x - cam.x) * p,
      y: cam.y + (k.y - cam.y) * p,
      zoom: cam.zoom + (k.zoom - cam.zoom) * p,
    };
  }
  return cam;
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
