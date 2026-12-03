import React from "react";
import { AbsoluteFill } from "remotion";
import { C, FONT } from "../theme";

/** Ink backdrop with a caption band along the bottom, under the content, never over it. */
export const Stage: React.FC<{ caption?: React.ReactNode; children: React.ReactNode }> = ({ caption, children }) => (
  <AbsoluteFill style={{ background: C.ink, fontFamily: FONT }}>
    {children}
    <div style={{
      position: "absolute", left: 0, right: 0, bottom: 0, height: 128,
      display: "flex", alignItems: "center", justifyContent: "center",
    }}>{caption}</div>
  </AbsoluteFill>
);
