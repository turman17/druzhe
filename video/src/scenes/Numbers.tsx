import React from "react";
import { AbsoluteFill, Easing, interpolate, spring, useCurrentFrame, useVideoConfig } from "remotion";
import { C, FONT } from "../theme";

const Stat: React.FC<{ value: string; label: string; delay: number }> = ({ value, label, delay }) => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();
  const p = spring({ frame: frame - delay, fps, config: { damping: 200 } });
  return (
    <div style={{
      display: "flex", flexDirection: "column", alignItems: "center", gap: 18, width: 760,
      opacity: p, transform: `translateY(${(1 - p) * 40}px)`,
    }}>
      <div style={{ font: `700 220px/1 ${FONT}`, letterSpacing: "-0.05em", color: C.teal400, fontVariantNumeric: "tabular-nums" }}>
        {value}
      </div>
      <div style={{ font: `500 46px/1.2 ${FONT}`, color: C.paper, letterSpacing: "-0.01em" }}>{label}</div>
    </div>
  );
};

/** 6. "3.4× faster than Claude in Chrome · 0 unwanted publishes": two counters. */
export const Numbers: React.FC = () => {
  const frame = useCurrentFrame();
  const up = interpolate(frame, [4, 34], [0, 3.4], {
    extrapolateLeft: "clamp", extrapolateRight: "clamp", easing: Easing.out(Easing.cubic),
  });
  const rule = interpolate(frame, [10, 30], [0, 1], { extrapolateLeft: "clamp", extrapolateRight: "clamp", easing: Easing.out(Easing.cubic) });
  return (
    <AbsoluteFill style={{ background: C.ink, alignItems: "center", justifyContent: "center" }}>
      <div style={{ display: "flex", alignItems: "center" }}>
        <Stat value={`${up.toFixed(1)}×`} label="faster than Claude in Chrome" delay={0} />
        <div style={{ width: 2, height: 260 * rule, background: C.line }} />
        <Stat value="0" label="unwanted publishes" delay={8} />
      </div>
    </AbsoluteFill>
  );
};
