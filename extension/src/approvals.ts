// Approvals the daemon asks for (confirm_ask). The popup is one of several places to answer; the
// daemon takes the first answer and withdraws the rest with confirm_cancel.

import type { RelayMsg, Sending } from "./protocol";

export interface Approval {
  id: number;
  /** Human-readable action, e.g. `click "Publish now"`. */
  summary: string;
  origin: string;
  reason: string;
  /** `{{profile.x}}` keys the action would fill. */
  keys: string[];
  /** Epoch ms after which the daemon counts it as denied. */
  expiresAt: number;
  /** The held request, when the action sends one: page data, shown as text only. */
  sending?: Sending;
}

export class Approvals {
  private pending: Approval[] = [];

  constructor(
    private send: (msg: RelayMsg) => void,
    private changed: () => void,
  ) {}

  /** Oldest first: the popup shows them one at a time in this order. */
  get list(): readonly Approval[] {
    return this.pending;
  }

  ask(m: Extract<RelayMsg, { type: "confirm_ask" }>): void {
    if (this.pending.some((p) => p.id === m.id)) return;
    this.pending = [
      ...this.pending,
      {
        id: m.id,
        summary: m.summary,
        origin: m.origin,
        reason: m.reason,
        keys: m.keys ?? [],
        expiresAt: m.expires_at,
        ...(m.sending !== undefined && { sending: m.sending }),
      },
    ];
    this.changed();
  }

  /** Answered elsewhere, timed out or withdrawn. */
  cancel(id: number): void {
    if (this.drop(id)) this.changed();
  }

  /** Sends the answer at most once, and only for a request still pending. */
  answer(id: number, approve: boolean, remember?: Remember): boolean {
    if (!this.drop(id)) return false;
    this.send({ type: "confirm_answer", id, approve, ...(remember !== undefined && { remember }) });
    this.changed();
    return true;
  }

  /** The link to the daemon went down: the requests it asked are gone with it. */
  clear(): void {
    if (this.pending.length === 0) return;
    this.pending = [];
    this.changed();
  }

  private drop(id: number): boolean {
    const rest = this.pending.filter((p) => p.id !== id);
    if (rest.length === this.pending.length) return false;
    this.pending = rest;
    return true;
  }
}

export type Remember = "allow" | "ask";

/** What to remember for the element on this site. "Always allow" only counts with Approve, so a
 *  Deny never teaches the daemon to stop asking; "Always ask" counts with either button. */
export function rememberFor(choice: Remember | undefined, approve: boolean): Remember | undefined {
  if (choice === "allow") return approve ? "allow" : undefined;
  return choice;
}

export type IconName = "idle" | "active" | "attention";

/** The toolbar icon and badge text for this many waiting approvals, human checks and attached tabs. Approvals win the count. */
export function indicator(pending: number, attached: number, checks = 0, approvalsOff = false): { icon: IconName; badge: string } {
  if (pending > 0) return { icon: "attention", badge: String(pending) };
  if (checks > 0) return { icon: "attention", badge: "!" };
  // Stays while the user's "Don't ask me" is on, so it is never forgotten.
  return { icon: attached > 0 ? "active" : "idle", badge: approvalsOff ? "OFF" : "" };
}

/** Enter denies (the safe default); Cmd or Ctrl+Enter approves. */
export function approvalKey(e: { key: string; metaKey: boolean; ctrlKey: boolean }): "approve" | "deny" | undefined {
  if (e.key !== "Enter") return undefined;
  return e.metaKey || e.ctrlKey ? "approve" : "deny";
}
