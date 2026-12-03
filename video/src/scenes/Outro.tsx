import React from "react";
import { AbsoluteFill, Easing, interpolate, spring, useCurrentFrame, useVideoConfig } from "remotion";
import { Mark, Wordmark } from "../components/Mark";
import { C, FONT, MONO } from "../theme";

const INSTALL = "brew install turman17/tap/druzhe";

/** 7. The logo, the install line typed out, the repo. Ends still, so the loop cut is clean. */
export const Outro: React.FC = () => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();
  const logo = spring({ frame, fps, config: { damping: 200 } });
  const box = spring({ frame: frame - 8, fps, config: { damping: 200 } });
  const typed = Math.round(interpolate(frame, [14, 44], [0, INSTALL.length], { extrapolateLeft: "clamp", extrapolateRight: "clamp" }));
  const repo = interpolate(frame, [46, 58], [0, 1], { extrapolateLeft: "clamp", extrapolateRight: "clamp", easing: Easing.out(Easing.cubic) });
  const caret = typed < INSTALL.length || Math.floor(frame / 12) % 2 === 0;
  return (
    <AbsoluteFill style={{ background: C.ink, alignItems: "center", justifyContent: "center", fontFamily: FONT }}>
      <div style={{ display: "flex", flexDirection: "column", alignItems: "center", gap: 64 }}>
        <div style={{ display: "flex", alignItems: "center", gap: 32, opacity: logo, transform: `translateY(${(1 - logo) * -24}px)` }}>
          <Mark size={104} />
          <Wordmark size={100} />
        </div>
        <div style={{
          opacity: box, transform: `translateY(${(1 - box) * 24}px)`,
          background: C.ink2, borderRadius: 16, padding: "30px 44px", boxShadow: `0 0 0 1.5px ${C.line}`,
          font: `500 50px/1 ${MONO}`, color: C.paper, whiteSpace: "pre", minWidth: 1120,
        }}>
          <span style={{ color: C.teal400 }}>$ </span>
          {INSTALL.slice(0, typed)}
          <span style={{ display: "inline-block", width: 28, height: 52, marginLeft: 4, verticalAlign: "-8px", background: C.teal400, opacity: caret ? 1 : 0 }} />
        </div>
        <div style={{ font: `500 40px/1 ${FONT}`, color: C.muted, opacity: repo, transform: `translateY(${(1 - repo) * 12}px)` }}>
          github.com/<span style={{ color: C.paper }}>turman17/browser-agent</span>
        </div>
      </div>
    </AbsoluteFill>
  );
};
