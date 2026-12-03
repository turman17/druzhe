import React from "react";
import { AbsoluteFill, Easing, Img, interpolate, spring, staticFile, useCurrentFrame, useVideoConfig } from "remotion";
import { Caption } from "../components/Caption";
import { Browser, Cam, Camera, PageAt, lerpCam, sourceAt } from "../components/Footage";
import { Stage } from "../components/Stage";
import { FOOTAGE_DIR, Footage } from "../footage";
import { C, FONT, H, W } from "../theme";
import { VH, VW, pageUrl } from "./Shot";

// Beats, in scene frames (30 fps, 210 in all). The held click lands where the footage has it.
const PANEL_IN = 52; // the side panel slides in, the window steps aside
const ZOOM_IN = 74; // the camera moves onto the "Will send" preview
const APPROVE = 146; // you press Approve
const BACK = 160; // the panel leaves, the confirmation plays

const TOP = 24; // stage px kept above the zoomed panel
const clamp = { extrapolateLeft: "clamp", extrapolateRight: "clamp" } as const;
const ease = Easing.bezier(0.45, 0, 0.2, 1);

/** 5. The click on the irreversible button is held, the panel shows what would be sent, you
 *  approve, and the confirmation page appears. */
export const Hold: React.FC<{ footage: Footage; frames: number }> = ({ footage, frames }) => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();
  const { hold, segments } = footage;
  const panel = hold.panel;
  const CLICK = Math.min(40, Math.round((hold.t - segments.hold.from) * fps) + 4);

  // Page: play up to the click at 1×, stay on the held page while the panel is up, then the
  // confirmation segment.
  const t = frame < BACK
    ? Math.min(segments.hold.from + frame / fps, hold.t + 0.4, segments.hold.to)
    : sourceAt(segments.confirmed, frame - BACK, frames - BACK);
  // The form scene's zoom (fields and Confirm and pay) carries over; the button if there is none.
  const atButton: Cam = footage.zooms.find((z) => z.from <= segments.hold.from && z.to >= hold.t)
    ?? { x: hold.x, y: hold.y, zoom: 1.5 };
  const whole: Cam = { x: footage.width / 2, y: footage.height / 2, zoom: 1 };
  const out = interpolate(frame, [PANEL_IN - 6, PANEL_IN + 14], [0, 1], { ...clamp, easing: ease });
  const back = interpolate(frame, [BACK, BACK + 24], [0, 1], { ...clamp, easing: ease });
  const pageCam = frame < BACK ? lerpCam(atButton, whole, out) : whole;

  // Layout: the window shrinks to the left, the panel sits on the right.
  const aside = spring({ frame: frame - PANEL_IN, fps, config: { damping: 200 } }) * (1 - back);
  const winScale = 1 - 0.36 * aside;
  const winX = -330 * aside;
  const ps = 1.6; // panel CSS px → stage px
  const pw = panel.width * ps;
  const ph = panel.height * ps;
  const px = W - 140 - pw + (1 - aside) * (pw + 200);
  const py = (H - 128 - ph) / 2;

  // Stage camera onto the preview, then back out for the approve.
  const zin = interpolate(frame, [ZOOM_IN, ZOOM_IN + 26], [0, 1], { ...clamp, easing: ease });
  const zout = interpolate(frame, [APPROVE - 34, APPROVE - 10], [0, 1], { ...clamp, easing: ease });
  const z = zin * (1 - zout);
  const focusX = px + (panel.preview.x + panel.preview.w / 2) * ps;
  const focusY = py + (panel.preview.y + panel.preview.h / 2) * ps;
  // As close as fits the panel's top and the whole preview, at most 1.55×.
  const fit = (H - 128 - 16 - TOP) / ((panel.preview.y + panel.preview.h) * ps);
  const sz = 1 + (Math.min(1.55, Math.max(1, fit)) - 1) * z;
  // The preview's center glides to the middle of the stage as the scale grows.
  const stx = focusX + (W / 2 - focusX) * z - sz * focusX;
  // ...but the panel's top (its title and "Needs approval") stays in view.
  const sty = Math.max(focusY + ((H - 128) / 2 - focusY) * z - sz * focusY, py + (TOP - py) * z - sz * py);

  const press = interpolate(frame, [APPROVE, APPROVE + 4, APPROVE + 9], [1, 0.94, 1], clamp);
  const ripple = interpolate(frame, [APPROVE, APPROVE + 16], [0, 1], clamp);
  const held = spring({ frame: frame - CLICK, fps, config: { damping: 14 } }) * (1 - out);
  const ax = px + panel.approve.x * ps;
  const ay = py + panel.approve.y * ps;

  return (
    <Stage caption={<>
      <Caption text="**nothing is sent** until you approve" accent={C.amber400} from={CLICK - 4} />
    </>}>
      {/* Above the caption band: a zoomed panel runs off the bottom, never over the caption. */}
      <AbsoluteFill style={{ bottom: 128, height: H - 128, overflow: "hidden" }}>
      <AbsoluteFill style={{ transformOrigin: "0 0", transform: `translate(${stx}px, ${sty}px) scale(${sz})` }}>
        <AbsoluteFill style={{ alignItems: "center", paddingTop: 30 }}>
          <div style={{ transform: `translateX(${winX}px) scale(${winScale})`, transformOrigin: "50% 40%" }}>
            <Browser url={pageUrl(footage, t)} w={VW} h={VH}>
              <Camera footage={footage} cam={pageCam} w={VW} h={VH}>
                <PageAt footage={footage} t={t} />
                {held > 0.01 && (
                  <div style={{
                    position: "absolute", left: hold.x, top: hold.y + 34, transform: `translate(-50%, 0) scale(${held})`,
                    transformOrigin: "50% 0", background: C.amber600, color: "#fff", borderRadius: 999,
                    padding: "6px 14px", font: `600 17px/1 ${FONT}`, whiteSpace: "nowrap",
                    boxShadow: "0 4px 14px rgba(0,0,0,.25)",
                  }}>held · needs you</div>
                )}
              </Camera>
            </Browser>
          </div>
        </AbsoluteFill>
        {aside > 0.001 && (
          <div style={{
            position: "absolute", left: px, top: py, width: pw, height: ph, borderRadius: 18, overflow: "hidden",
            boxShadow: `0 0 0 1.5px ${C.amber600}, 0 30px 80px rgba(0,0,0,.5)`,
          }}>
            <Img src={staticFile(`${FOOTAGE_DIR}/${panel.file}`)} style={{ width: pw, height: ph, display: "block" }} />
            <div style={{
              position: "absolute", left: panel.approve.x * ps, top: panel.approve.y * ps,
              width: 120, height: 120, marginLeft: -60, marginTop: -60, borderRadius: "50%",
              border: `3px solid ${C.teal400}`, opacity: ripple > 0 && ripple < 1 ? 1 - ripple : 0,
              transform: `scale(${0.3 + ripple * 1.4})`,
            }} />
          </div>
        )}
        {frame >= APPROVE - 14 && frame < BACK && (
          <svg width={34} height={34} viewBox="0 0 32 32" style={{
            position: "absolute",
            left: interpolate(frame, [APPROVE - 14, APPROVE - 2], [ax + 160, ax - 4], { ...clamp, easing: ease }),
            top: interpolate(frame, [APPROVE - 14, APPROVE - 2], [ay + 120, ay - 4], { ...clamp, easing: ease }),
            transform: `scale(${press})`, filter: "drop-shadow(0 2px 4px rgba(0,0,0,.4))",
          }}>
            <path d="M3 2L27 15.5L16.5 17.8L11 29L3 2Z" fill="#fff" stroke={C.ink} strokeWidth={1.5} strokeLinejoin="round" />
          </svg>
        )}
      </AbsoluteFill>
      </AbsoluteFill>
    </Stage>
  );
};
