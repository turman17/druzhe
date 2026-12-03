import React from "react";
import { Easing, interpolate, spring, useCurrentFrame, useVideoConfig } from "remotion";
import { C, FONT } from "../theme";

/** One kinetic caption line: words rise in one after another, `**words**` take the accent. */
export const Caption: React.FC<{
  text: string;
  from?: number;
  to?: number;
  accent?: string;
  size?: number;
}> = ({ text, from = 0, to = Infinity, accent = C.teal400, size = 52 }) => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();
  if (frame < from || frame >= to) return null;
  const words = text.split(/(\*\*[^*]+\*\*)/).filter(Boolean).flatMap((part) => {
    const hot = part.startsWith("**");
    return part.replace(/\*\*/g, "").split(/(?<=\s)/).map((w) => ({ w, hot }));
  });
  const out = to === Infinity ? 0 : interpolate(frame, [to - 8, to], [0, 1], {
    extrapolateLeft: "clamp", extrapolateRight: "clamp", easing: Easing.in(Easing.cubic),
  });
  return (
    <div style={{
      font: `600 ${size}px/1.15 ${FONT}`, letterSpacing: "-0.015em", color: C.paper,
      whiteSpace: "pre", textAlign: "center",
      opacity: 1 - out, transform: `translateY(${-14 * out}px)`,
    }}>
      {words.map(({ w, hot }, i) => {
        const p = spring({ frame: frame - from - i * 2, fps, config: { damping: 200, mass: 0.6 } });
        return (
          <span key={i} style={{
            display: "inline-block", color: hot ? accent : undefined,
            opacity: p, transform: `translateY(${(1 - p) * 26}px)`,
          }}>{w}</span>
        );
      })}
    </div>
  );
};
