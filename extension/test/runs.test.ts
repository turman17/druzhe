import { describe, expect, it } from "vitest";
import type { RelayMsg } from "../src/protocol";
import { MAX_STEPS, Runs, duration } from "../src/runs";

const step = (task_id: string, summary: string, tab_id: number | null = 7, status = "ok"): Extract<RelayMsg, { type: "run_step" }> => ({
  type: "run_step",
  task_id,
  summary,
  status,
  tab_id,
  ts_ms: 1,
});

function setup() {
  const sent: RelayMsg[] = [];
  let changes = 0;
  const r = new Runs((m) => sent.push(m), () => changes++);
  return { r, sent, changes: () => changes };
}

describe("Runs", () => {
  it("collects steps of one task and starts over on a new task", () => {
    const { r, changes } = setup();
    r.step(step("a", "open"));
    r.step(step("a", "type", null));
    expect(r.run).toMatchObject({ taskId: "a", count: 2, tabId: 7, stopping: false });
    expect(r.run?.steps.map((s) => s.summary)).toEqual(["open", "type"]);
    r.step(step("b", "click", 9));
    expect(r.run).toMatchObject({ taskId: "b", count: 1, tabId: 9 });
    expect(changes()).toBe(3);
  });

  it("keeps the last MAX_STEPS steps but counts all of them", () => {
    const { r } = setup();
    for (let i = 0; i < MAX_STEPS + 5; i++) r.step(step("a", `s${i}`));
    expect(r.run?.steps).toHaveLength(MAX_STEPS);
    expect(r.run?.steps[0].summary).toBe("s5");
    expect(r.run?.count).toBe(MAX_STEPS + 5);
  });

  it("ends the run on its recap and keeps the recap", () => {
    const { r } = setup();
    r.step(step("a", "open"));
    r.finish({ type: "run_recap", task_id: "a", title: "Done", steps: 1, wall_ms: 900, tokens: 10, cost_usd: 0.5, flow: "f", gif: "/tmp/a.gif" });
    expect(r.run).toBeUndefined();
    expect(r.recap).toEqual({ taskId: "a", title: "Done", steps: 1, wallMs: 900, tokens: 10, costUsd: 0.5, flow: "f", gif: "/tmp/a.gif" });
  });

  it("does not end a newer run on an older task's recap", () => {
    const { r } = setup();
    r.step(step("b", "open"));
    r.finish({ type: "run_recap", task_id: "a", title: "Old", steps: 1, wall_ms: 1 });
    expect(r.run?.taskId).toBe("b");
    expect(r.recap).toEqual({ taskId: "a", title: "Old", steps: 1, wallMs: 1 });
  });

  it("sends stop and marks the run as stopping until the recap", () => {
    const { r, sent } = setup();
    r.step(step("a", "open"));
    r.stop();
    expect(sent).toEqual([{ type: "stop", task_id: "a" }]);
    expect(r.run?.stopping).toBe(true);
    // A step that was already on its way keeps the run stopping.
    r.step(step("a", "type"));
    expect(r.run?.stopping).toBe(true);
  });

  it("still sends stop with no run shown", () => {
    const { r, sent } = setup();
    r.stop();
    expect(sent).toEqual([{ type: "stop" }]);
    expect(r.run).toBeUndefined();
  });

  it("sends takeover and hand back once each", () => {
    const { r, sent } = setup();
    r.setTakeover(7, true);
    r.setTakeover(7, true);
    expect(r.takeover).toEqual([7]);
    r.setTakeover(7, false);
    r.setTakeover(7, false);
    expect(r.takeover).toEqual([]);
    expect(sent).toEqual([
      { type: "takeover", tab_id: 7, on: true },
      { type: "takeover", tab_id: 7, on: false },
    ]);
  });

  it("forgets a driven tab that was closed without telling the daemon", () => {
    const { r, sent } = setup();
    r.setTakeover(7, true);
    r.tabRemoved(7);
    expect(r.takeover).toEqual([]);
    expect(sent).toHaveLength(1);
  });

  it("drops the run on disconnect and resends takeover to a new daemon", () => {
    const { r, sent } = setup();
    r.step(step("a", "open"));
    r.setTakeover(7, true);
    r.disconnected();
    expect(r.run).toBeUndefined();
    expect(r.takeover).toEqual([7]);
    sent.length = 0;
    r.resend();
    expect(sent).toEqual([{ type: "takeover", tab_id: 7, on: true }]);
  });
});

describe("duration", () => {
  it.each([
    [400, "0 s"],
    [9_000, "9 s"],
    [60_000, "1 min"],
    [65_400, "1 min 5 s"],
  ])("%i ms is %s", (ms, text) => expect(duration(ms)).toBe(text));
});
