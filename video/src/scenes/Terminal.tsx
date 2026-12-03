import React from "react";
import { AbsoluteFill, Easing, interpolate, spring, useCurrentFrame, useVideoConfig } from "remotion";
import { Caption } from "../components/Caption";
import { Stage } from "../components/Stage";
import { Footage } from "../footage";
import { C, MONO } from "../theme";

const TYPE_FROM = 8;
const TYPE_TO = 50;
const SENT = 56;
const TOOL_EVERY = 13;
const SHOWN = 4;

const short = (v: unknown, n: number) => {
  const s = JSON.stringify(v);
  return s.length > n ? `${s.slice(0, n - 2)}…"` : s;
};

/** 2. The host prompt types the request, then the first tool calls from the real log arrive. */
export const Terminal: React.FC<{ footage: Footage }> = ({ footage }) => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();
  const { prompt, tools } = footage;
  const typed = Math.round(interpolate(frame, [TYPE_FROM, TYPE_TO], [0, prompt.length], { extrapolateLeft: "clamp", extrapolateRight: "clamp" }));
  const sent = frame >= SENT;
  const win = spring({ frame, fps, config: { damping: 200 } });
  const push = interpolate(frame, [0, 120], [1, 1.05], { easing: Easing.inOut(Easing.quad) });
  const caret = !sent && (typed < prompt.length || Math.floor(frame / 10) % 2 === 0);
  return (
    <Stage caption={<Caption text="ask in **Claude**, Codex or Gemini" from={6} />}>
      <AbsoluteFill style={{ alignItems: "center", paddingTop: 60 }}>
        <div style={{
          width: 1500, height: 840, borderRadius: 16, background: C.ink2, overflow: "hidden",
          boxShadow: `0 0 0 1px ${C.line}, 0 30px 80px rgba(0,0,0,.5)`,
          transform: `scale(${push * (0.96 + 0.04 * win)})`, opacity: win, transformOrigin: "50% 30%",
          font: `400 30px/1.5 ${MONO}`, color: C.paper,
        }}>
          <div style={{ height: 52, display: "flex", alignItems: "center", padding: "0 22px", gap: 9, borderBottom: `1px solid ${C.line}` }}>
            {[0, 1, 2].map((i) => <span key={i} style={{ width: 13, height: 13, borderRadius: 7, background: "#3A4A48" }} />)}
            <span style={{ flex: 1, textAlign: "center", font: `500 20px ${MONO}`, color: C.muted, marginRight: 60 }}>
              {footage.host ?? "claude"}
            </span>
          </div>
          <div style={{ padding: "34px 48px", display: "flex", flexDirection: "column", gap: 22 }}>
            <div style={{ color: C.muted, fontSize: 24 }}>
              <span style={{ color: "#D97757" }}>✻</span> Claude Code <span style={{ opacity: 0.6 }}>· druzhe connected</span>
            </div>
            {sent ? (
              <div style={{ color: C.muted }}>&gt; <span style={{ color: C.paper }}>{prompt}</span></div>
            ) : (
              <div style={{ border: `1.5px solid #3A4A48`, borderRadius: 12, padding: "16px 22px" }}>
                <span style={{ color: C.muted }}>&gt; </span>{prompt.slice(0, typed)}
                <span style={{ display: "inline-block", width: 16, height: 36, verticalAlign: "-6px", marginLeft: 2, background: C.paper, opacity: caret ? 1 : 0 }} />
              </div>
            )}
            {tools.slice(0, SHOWN).map((tool, i) => {
              const at = SENT + 6 + i * TOOL_EVERY;
              const p = spring({ frame: frame - at, fps, config: { damping: 200 } });
              if (frame < at) return null;
              const args = Object.entries(tool.args).map(([k, v]) => `${k}: ${short(v, 44)}`).join(", ");
              const done = frame >= at + 9;
              return (
                <div key={i} style={{ opacity: p, transform: `translateY(${(1 - p) * 14}px)`, lineHeight: 1.35 }}>
                  <div style={{ whiteSpace: "nowrap", overflow: "hidden", textOverflow: "ellipsis" }}>
                    <span style={{ color: done ? C.teal400 : C.muted }}>⏺ </span>
                    <span style={{ fontWeight: 500 }}>druzhe · {tool.name}</span>
                    <span style={{ color: C.muted }}>({args})</span>
                  </div>
                  {done && tool.result && (
                    <div style={{ color: C.muted, fontSize: 25, paddingLeft: 30, whiteSpace: "nowrap", overflow: "hidden", textOverflow: "ellipsis" }}>⎿ {tool.result}</div>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      </AbsoluteFill>
    </Stage>
  );
};
