// Pure welcome page model: PopupState and the OS in, which setup step to show out. welcome.ts
// only turns it into DOM.

import { setupKind } from "./connection";
import type { PopupState, Tone } from "./view";

export type Os = "mac" | "linux" | "windows" | "other";

export const BREW = "brew trust turman17/tap; brew install turman17/tap/druzhe";
export const SCRIPT = "curl -fsSL https://raw.githubusercontent.com/turman17/druzhe/main/install.sh | sh";
export const NPX = "npx -y druzhe";
export const CONNECT = "druzhe connect --yes";
export const DASHBOARD = "druzhe ui";
/** How often the page tries the bridge while waiting for setup, instead of the service worker's backoff. */
export const NUDGE_MS = 2_000;
export const EXAMPLE = "Use Druzhe to open news.ycombinator.com and summarize the top 5 stories.";

/** From `navigator.userAgentData.platform` ("macOS") or, without it, `navigator.platform` ("MacIntel"). */
export function detectOs(platform: string): Os {
  if (/mac/i.test(platform)) return "mac";
  if (/win/i.test(platform)) return "windows";
  if (/linux|x11|cros/i.test(platform)) return "linux";
  return "other";
}

export interface Install {
  label: string;
  command: string;
}

/** The easiest way first: Homebrew on macOS, the script on Linux, Node anywhere. */
export function installs(os: Os): Install[] {
  switch (os) {
    case "mac":
      return [
        { label: "With Homebrew", command: BREW },
        { label: "Or with the install script", command: SCRIPT },
        { label: "Or with Node, on any OS", command: NPX },
      ];
    case "linux":
    case "other":
      return [
        { label: "With the install script", command: SCRIPT },
        { label: "Or with Node, on any OS", command: NPX },
      ];
    case "windows":
      return [{ label: "With Node", command: NPX }];
  }
}

export interface AgentRow {
  name: string;
  /** Absent: this agent gets no MCP server (or no skill). */
  mcp?: boolean;
  skill?: boolean;
  connected: boolean;
}

export type Step =
  | { kind: "checking" }
  | { kind: "missing"; installs: Install[] }
  | { kind: "forbidden"; command: string }
  /** `version` and `agents` come from the daemon's status; absent while it is not running or too old to answer. */
  | { kind: "linked"; version?: string; agents?: AgentRow[] };

export interface WelcomeModel {
  pill: { tone: Tone; label: string };
  announce: string;
  step: Step;
  version: string;
  dashboardUrl?: string;
}

export function welcomeView(s: PopupState, os: Os): WelcomeModel {
  const base = { version: s.version, ...(s.dashboardUrl !== undefined && { dashboardUrl: s.dashboardUrl }) };
  switch (s.status) {
    case "connecting":
      return { ...base, pill: { tone: "neutral", label: "Checking" }, announce: "Checking for Druzhe", step: { kind: "checking" } };
    case "setup":
      return setupKind(s.reason) === "forbidden"
        ? { ...base, pill: { tone: "warn", label: "Not linked" }, announce: "Druzhe is installed but not linked", step: { kind: "forbidden", command: CONNECT } }
        : { ...base, pill: { tone: "warn", label: "Not installed" }, announce: "Druzhe is not installed", step: { kind: "missing", installs: installs(os) } };
    // Offline: Chrome started the bridge, so the program is there and allows us; the daemon
    // starts when an AI app uses Druzhe.
    case "offline":
    case "connected": {
      const d = s.status === "connected" ? s.daemon : undefined;
      return {
        ...base,
        pill: { tone: "ok", label: "Linked" },
        announce: "Druzhe is installed and linked",
        step: {
          kind: "linked",
          ...(d !== undefined && {
            version: d.version,
            agents: d.agents
              .filter((a) => a.present)
              .map((a) => ({
                name: a.name,
                ...(a.mcp !== undefined && { mcp: a.mcp }),
                ...(a.skill !== undefined && { skill: a.skill }),
                connected: a.mcp !== false && a.skill !== false,
              })),
          }),
        },
      };
    }
  }
}
