// Human checks (a CAPTCHA) the daemon needs the user to solve in a tab, and notices: blocks only the
// user can fix (file access, a page Chrome keeps from extensions, the allowlist, a tab not handed
// over, an upload folder not allowed). The daemon clears each one itself when it is passed or fixed.

import type { RelayMsg } from "./protocol";

export interface Attention {
  id: number;
  kind: string;
  /** The tab to bring to the front, if the daemon knows it. */
  tabId: number | null;
  site: string;
  message: string;
}

export class Attentions {
  private pending: Attention[] = [];

  constructor(private changed: () => void) {}

  /** Oldest first. */
  get list(): readonly Attention[] {
    return this.pending;
  }

  /** A repeat of a notice of the same kind on the same tab replaces it instead of stacking; returns the ids it replaced. */
  raise(m: Extract<RelayMsg, { type: "attention" }>): number[] {
    if (this.pending.some((a) => a.id === m.id)) return [];
    const same = (a: Attention) => isNotice(a.kind) && a.kind === m.kind && a.tabId === m.tab_id;
    const replaced = this.pending.filter(same).map((a) => a.id);
    this.pending = [...this.pending.filter((a) => !same(a)), { id: m.id, kind: m.kind, tabId: m.tab_id, site: m.site, message: m.message }];
    this.changed();
    return replaced;
  }

  clear(id: number): void {
    const rest = this.pending.filter((a) => a.id !== id);
    if (rest.length === this.pending.length) return;
    this.pending = rest;
    this.changed();
  }

  /** The link to the daemon went down: it can no longer tell us when the check is over. */
  clearAll(): void {
    if (this.pending.length === 0) return;
    this.pending = [];
    this.changed();
  }
}

/** Toast text for a human check. */
export function toastMessage(site: string): string {
  return `Druzhe needs you: solve the check on ${site}`;
}

/** The notice kinds; anything else (`captcha`, `check`) is a human check. */
export const NOTICES = ["file_access", "restricted_page", "allowlist", "tab_access", "upload_folder"] as const;

export function isNotice(kind: string): boolean {
  return (NOTICES as readonly string[]).includes(kind);
}

/** The Chrome notification's text: the daemon's fixed message for a notice. */
export function notificationText(a: Pick<Attention, "kind" | "site" | "message">): string {
  return isNotice(a.kind) ? a.message : toastMessage(a.site);
}
