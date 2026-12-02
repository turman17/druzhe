// Human checks (a CAPTCHA) the daemon needs the user to solve in a tab. The daemon clears each one
// itself when the check is passed.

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

  raise(m: Extract<RelayMsg, { type: "attention" }>): void {
    if (this.pending.some((a) => a.id === m.id)) return;
    this.pending = [...this.pending, { id: m.id, kind: m.kind, tabId: m.tab_id, site: m.site, message: m.message }];
    this.changed();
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

/** Toast text for an attention. */
export function toastMessage(site: string): string {
  return `Druzhe needs you: solve the check on ${site}`;
}
