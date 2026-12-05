// The Permissions settings as the daemon sends them (`settings`), and the pure parts of the
// options page: what each section shows. The daemon owns the settings; the page only asks it to
// change them, and only the user can: no agent has a way here.

export type Access = "act" | "read" | "off";

export interface AgentAccess {
  id: string;
  label: string;
  access: Access;
}

export interface Permissions {
  approvals_mode: "ask" | "off";
  trusted_sites: string[];
  native_dialog: boolean;
  agents: AgentAccess[];
  /** The allowlist; empty allows every site. */
  sites: string[];
  upload_dirs: string[];
  /** Names only: values come one at a time, when the user presses Show. */
  profile_keys: string[];
}

export const ACCESS: { value: Access; label: string }[] = [
  { value: "act", label: "Can act" },
  { value: "read", label: "Read only" },
  { value: "off", label: "Off" },
];

/** What the "Don't ask me" confirmation says. */
export const OFF_WARNING = "Druzhe will send payments, posts and forms without asking you. Anything it does is still logged.";

/** The banner the popup, side panel and options page show while approvals are off. */
export const OFF_BANNER = "Approvals off: Druzhe sends without asking you.";

const strings = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : []);

/** The daemon's settings, with anything missing or malformed as its safe default. */
export function parsePermissions(v: Record<string, unknown>): Permissions {
  const agents = Array.isArray(v.agents)
    ? v.agents.flatMap((a): AgentAccess[] => {
        const o = a as Record<string, unknown>;
        const access = ACCESS.find((x) => x.value === o?.access)?.value;
        return typeof o?.id === "string" && access !== undefined ? [{ id: o.id, label: typeof o.label === "string" ? o.label : o.id, access }] : [];
      })
    : [];
  return {
    approvals_mode: v.approvals_mode === "off" ? "off" : "ask",
    trusted_sites: strings(v.trusted_sites),
    native_dialog: v.native_dialog === true,
    agents,
    sites: strings(v.sites),
    upload_dirs: strings(v.upload_dirs),
    profile_keys: strings(v.profile_keys),
  };
}

export function approvalsOff(p: Permissions | undefined): boolean {
  return p?.approvals_mode === "off";
}

/** `list` with `item` added (trimmed, once), or undefined when there is nothing new to add. */
export function added(list: string[], item: string): string[] | undefined {
  const x = item.trim();
  return x === "" || list.includes(x) ? undefined : [...list, x];
}

export function removed(list: string[], item: string): string[] {
  return list.filter((x) => x !== item);
}

/** The dashboard's page listing remembered buttons ("Always allow" / "Always ask"). */
export function rememberedUrl(dashboard: string | undefined): string | undefined {
  if (dashboard === undefined) return undefined;
  try {
    const u = new URL(dashboard);
    u.searchParams.set("page", "approvals");
    return u.toString();
  } catch {
    return undefined;
  }
}
