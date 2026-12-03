import React from "react";
import { AbsoluteFill, interpolate, useCurrentFrame } from "remotion";
import { Caption } from "../components/Caption";
import { Browser, Camera, PageAt, camera } from "../components/Footage";
import { Stage } from "../components/Stage";
import { Footage, Range } from "../footage";

/** Window content size on the 1920×1080 stage (16:9, room for the caption band). */
export const VW = 1536;
export const VH = 864;

export const pageUrl = (f: Footage) => {
  const nav = f.tools.find((t) => typeof t.args.url === "string");
  try {
    const u = new URL(String(nav?.args.url));
    return u.host + u.pathname;
  } catch {
    return "";
  }
};

/** Source time at scene frame `frame` when `range` is played over `frames`. */
export const sourceAt = (range: Range, frame: number, frames: number) =>
  interpolate(frame, [0, frames], [range.from, range.to], { extrapolateRight: "clamp" });

/** 3 and 4. A stretch of the run in the browser window, the camera following the cursor. */
export const Shot: React.FC<{
  footage: Footage;
  range: Range;
  frames: number;
  wide?: boolean;
  captions: { text: string; from: number; to?: number }[];
}> = ({ footage, range, frames, wide = false, captions }) => {
  const frame = useCurrentFrame();
  const t = sourceAt(range, frame, frames);
  const cam = camera(footage, range.from, t, wide);
  return (
    <Stage caption={captions.map((c, i) => <Caption key={i} {...c} />)}>
      <AbsoluteFill style={{ alignItems: "center", paddingTop: 30 }}>
        <Browser url={pageUrl(footage)} w={VW} h={VH}>
          <Camera footage={footage} cam={cam} w={VW} h={VH}>
            <PageAt footage={footage} t={t} />
          </Camera>
        </Browser>
      </AbsoluteFill>
    </Stage>
  );
};
