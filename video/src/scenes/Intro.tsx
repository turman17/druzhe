import React from "react";
import { AbsoluteFill, Easing, interpolate, spring, useCurrentFrame, useVideoConfig } from "remotion";
import { Mark, Wordmark } from "../components/Mark";
import { C, FONT } from "../theme";

/** 1. The mark builds (tile, cursor, companion), the name slides out of it, then the promise. */
export const Intro: React.FC = () => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();
  const tile = spring({ frame, fps, config: { damping: 14, mass: 0.7 } });
  const cursor = spring({ frame: frame - 7, fps, config: { damping: 18 } });
  const dot = spring({ frame: frame - 13, fps, config: { damping: 10, mass: 0.5 } });
  const name = spring({ frame: frame - 18, fps, config: { damping: 200 } });
  const line = interpolate(frame, [34, 48], [0, 1], {
    extrapolateLeft: "clamp", extrapolateRight: "clamp", easing: Easing.out(Easing.cubic),
  });
  // A slow push the whole time, so the hold doesn't feel frozen.
  const push = interpolate(frame, [0, 75], [1, 1.04]);
  return (
    <AbsoluteFill style={{ background: C.ink, alignItems: "center", justifyContent: "center", fontFamily: FONT }}>
      <div style={{ transform: `scale(${push})`, display: "flex", flexDirection: "column", alignItems: "center", gap: 44 }}>
        <div style={{ display: "flex", alignItems: "center" }}>
          <Mark size={136} tile={tile} cursor={cursor} dot={dot} />
          <div style={{ overflow: "hidden", width: 430 * name, marginLeft: 36 * name }}>
            <div style={{ transform: `translateX(${(1 - name) * -60}px)`, opacity: name }}>
              <Wordmark size={128} />
            </div>
          </div>
        </div>
        <div style={{
          font: `500 40px/1 ${FONT}`, color: C.muted, letterSpacing: "0.01em",
          opacity: line, transform: `translateY(${(1 - line) * 16}px)`,
        }}>
          your browser <span style={{ color: C.teal600, padding: "0 10px" }}>·</span> your{" "}
          <span style={{ color: C.amber400 }}>approval</span>
        </div>
      </div>
    </AbsoluteFill>
  );
};
