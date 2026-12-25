// The run the daemon reports (run_step, run_recap) and the tabs the user has taken over. The side
// panel shows these; the daemon owns the run itself, so this is display state only.

import type { RelayMsg } from "./protocol";

export interface Step {
  summary: string;
  /** `ok`, `denied`, `failed` or `held`. */
  status: string;
  tabId: number | null;
  ts: number;
}

export interface Run {
  taskId: string;
  /** Newest last, at most MAX_STEPS. */
  steps: Step[];
  /** Total steps seen, including ones dropped from `steps`. */
  count: number;
  /** The tab of the latest step that had one. */
  tabId: number | null;
  /** Stop was sent; the daemon's recap ends the run. */
  stopping: boolean;
}

export interface Recap {
  taskId: string;
  title: string;
  steps: number;
  wallMs: number;
  tokens?: number;
  costUsd?: number;
  flow?: string;
  gif?: string;
}

export const MAX_STEPS = 30;

export class Runs {
  private live: Run | undefined;
  private last: Recap | undefined;
  private driving = new Set<number>();

  constructor(
    private send: (msg: RelayMsg) => void,
    private changed: () => void,
  ) {}

  get run(): Run | undefined {
    return this.live;
  }

  get recap(): Recap | undefined {
    return this.last;
  }

  /** Tabs the user is driving, so the daemon is paused on them. */
  get takeover(): number[] {
    return [...this.driving];
  }

  step(m: Extract<RelayMsg, { type: "run_step" }>): void {
    const s: Step = { summary: m.summary, status: m.status, tabId: m.tab_id, ts: m.ts_ms };
    const run = this.live?.taskId === m.task_id ? this.live : { taskId: m.task_id, steps: [], count: 0, tabId: null, stopping: false };
    this.live = {
      ...run,
      steps: [...run.steps, s].slice(-MAX_STEPS),
      count: run.count + 1,
      tabId: m.tab_id ?? run.tabId,
    };
    this.changed();
  }

  finish(m: Extract<RelayMsg, { type: "run_recap" }>): void {
    if (this.live?.taskId === m.task_id) this.live = undefined;
    this.last = {
      taskId: m.task_id,
      title: m.title,
      steps: m.steps,
      wallMs: m.wall_ms,
      ...(m.tokens !== undefined && { tokens: m.tokens }),
      ...(m.cost_usd !== undefined && { costUsd: m.cost_usd }),
      ...(m.flow !== undefined && { flow: m.flow }),
      ...(m.gif !== undefined && { gif: m.gif }),
    };
    this.changed();
  }

  /**
   * Asks the daemon to stop the task shown (other agents' tasks go on); with no run shown,
   * every task, as the daemon may know of one.
   */
  stop(): void {
    this.send(this.live !== undefined ? { type: "stop", task_id: this.live.taskId } : { type: "stop" });
    if (this.live !== undefined) this.live = { ...this.live, stopping: true };
    this.changed();
  }

  setTakeover(tabId: number, on: boolean): void {
    if (this.driving.has(tabId) === on) return;
    if (on) this.driving.add(tabId);
    else this.driving.delete(tabId);
    this.send({ type: "takeover", tab_id: tabId, on });
    this.changed();
  }

  /** The tab is gone: nothing to hand back. */
  tabRemoved(tabId: number): void {
    if (this.driving.delete(tabId)) this.changed();
  }

  /** The daemon came back: tell it which tabs the user still drives. */
  resend(): void {
    for (const tabId of this.driving) this.send({ type: "takeover", tab_id: tabId, on: true });
  }

  /** The link to the daemon went down: its run is over or unknown. Takeover stays, and is resent on welcome. */
  disconnected(): void {
    if (this.live === undefined) return;
    this.live = undefined;
    this.changed();
  }
}

/** "9 s", "1 min 5 s". */
export function duration(ms: number): string {
  const s = Math.round(ms / 1000);
  if (s < 60) return `${s} s`;
  const m = Math.floor(s / 60);
  return s % 60 === 0 ? `${m} min` : `${m} min ${s % 60} s`;
}
