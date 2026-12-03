import React from "react";
import { C } from "../theme";

/** The Druzhe mark (extension/static/img/mark.svg) with its parts animatable: the tile's
 *  scale, the cursor's travel in and the companion dot's pop, each 0..1. */
export const Mark: React.FC<{ size: number; tile?: number; cursor?: number; dot?: number }> = ({
  size, tile = 1, cursor = 1, dot = 1,
}) => (
  <svg width={size} height={size} viewBox="0 0 32 32" style={{ overflow: "visible", display: "block" }}>
    <g style={{ transform: `scale(${tile})`, transformOrigin: "16px 16px" }}>
      <path d="M23 0H9C4.02944 0 0 4.02944 0 9V23C0 27.9706 4.02944 32 9 32H23C27.9706 32 32 27.9706 32 23V9C32 4.02944 27.9706 0 23 0Z" fill={C.teal600} />
    </g>
    <g style={{ transform: `translate(${(1 - cursor) * -7}px, ${(1 - cursor) * -7}px)`, opacity: cursor }}>
      <path d="M9 7.5L23.5 15.6L17.1 17.05L13.7 24L9 7.5Z" fill="white" stroke="white" strokeLinejoin="round" />
    </g>
    <g style={{ transform: `scale(${dot})`, transformOrigin: "24px 24px" }}>
      <circle cx="24" cy="24" r="3" fill="white" />
    </g>
  </svg>
);

export const Wordmark: React.FC<{ size: number }> = ({ size }) => (
  <span style={{ font: `700 ${size}px/1 "Inter", sans-serif`, letterSpacing: "-0.035em", color: C.paper }}>
    Druzhe
  </span>
);
