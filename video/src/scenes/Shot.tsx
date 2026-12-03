import React from "react";
import { AbsoluteFill, useCurrentFrame } from "remotion";
import { Caption } from "../components/Caption";
import { Browser, Camera, PageAt, camera, frameAt, sourceAt } from "../components/Footage";
import { Stage } from "../components/Stage";
import { Footage, Segment } from "../footage";

/** Window content size on the 1920×1080 stage (16:9, room for the caption band). */
export const VW = 1536;
export const VH = 864;

/** The address bar at source time `t`: the frame's URL, else the first page the host opened. */
export const pageUrl = (f: Footage, t: number) => {
  const nav = f.tools.find((t) => typeof t.args.url === "string");
  try {
    const u = new URL(String(frameAt(f, t).url ?? nav?.args.url));
    return u.host + u.pathname;
  } catch {
    return "";
  }
};

/** 3 and 4. A stretch of the run in the browser window, at most one zoom. */
export const Shot: React.FC<{
  footage: Footage;
  range: Segment;
  frames: number;
  captions: { text: string; from: number; to?: number }[];
}> = ({ footage, range, frames, captions }) => {
  const frame = useCurrentFrame();
  const t = sourceAt(range, frame, frames);
  const cam = camera(footage, range, frame, frames);
  return (
    <Stage caption={captions.map((c, i) => <Caption key={i} {...c} />)}>
      <AbsoluteFill style={{ alignItems: "center", paddingTop: 30 }}>
        <Browser url={pageUrl(footage, t)} w={VW} h={VH}>
          <Camera footage={footage} cam={cam} w={VW} h={VH}>
            <PageAt footage={footage} t={t} />
          </Camera>
        </Browser>
      </AbsoluteFill>
    </Stage>
  );
};
