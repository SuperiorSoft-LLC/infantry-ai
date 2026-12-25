// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
import { describe, expect, it } from "vitest";
import { createSubtasksStore, currentSubtask, looksLikeList, parseSteps, plainRefusal, progressOf, type Envelope, type Subtask } from "../src";

function link() {
  const sent: Envelope[] = [];
  const taps = new Set<(e: Envelope) => void>();
  return { sent, sendFrame: (e: Envelope) => (sent.push(e), true), onFrame: (l: (e: Envelope) => void) => (taps.add(l), () => void taps.delete(l)), push: (e: Envelope) => taps.forEach((t) => t(e)) };
}
const st = (position: number, state: Subtask["state"], extra: Partial<Subtask> = {}): Subtask => ({ id: `s${position}`, ticketId: "t1", position, title: `Step ${position}`, text: "", state, changedBy: "owner", changedAt: 1, createdAt: 1, ...extra });
const frame = (list: Subtask[], requestId?: string): Envelope => ({ type: "subtasks", data: JSON.stringify({ ticketId: "t1", subtasks: list, completed: false }), requestId });

describe("subtasks store", () => {
  it("asks once per ticket and holds the list in position order", () => {
    const l = link();
    const s = createSubtasksStore(l);
    s.getState().ensure("t1");
    s.getState().ensure("t1");
    expect(l.sent.map((e) => [e.type, e.data])).toEqual([["subtask_list", "t1"]]);
    l.push(frame([st(2, "open"), st(1, "done", { proof: "ok" })]));
    expect(s.getState().byTicket.t1.map((x) => x.position)).toEqual([1, 2]);
  });

  it("sends add, block, waive with the daemon's field names", () => {
    const l = link();
    const s = createSubtasksStore(l);
    s.getState().act("t1", { action: "add", title: "Write tests" });
    s.getState().act("t1", { action: "block", subtaskId: "s1", reason: "needs the key" });
    s.getState().act("t1", { action: "waive", subtaskId: "s2", reason: "not needed" });
    expect(l.sent.map((e) => JSON.parse(e.data))).toEqual([
      { ticketId: "t1", action: "add", title: "Write tests" },
      { ticketId: "t1", action: "block", subtaskId: "s1", reason: "needs the key" },
      { ticketId: "t1", action: "waive", subtaskId: "s2", reason: "not needed" },
    ]);
  });

  it("shows a refusal as one plain sentence on its ticket and clears it on the next good answer", () => {
    const l = link();
    const s = createSubtasksStore(l);
    s.getState().act("t1", { action: "waive", subtaskId: "s1", reason: "x" });
    const rid = l.sent[0].requestId as string;
    l.push({ type: "error", requestId: rid, data: "subtask_act refused: only the PM or the owner may waive a subtask" });
    expect(s.getState().refusal.t1).toBe("only the PM or the owner may waive a subtask.");
    l.push(frame([st(1, "waived", { reason: "x" })]));
    expect(s.getState().refusal.t1).toBeUndefined();
  });

  it("goes live: a pushed subtasks frame (subtask.changed) replaces the list with no request", () => {
    const l = link();
    const s = createSubtasksStore(l);
    l.push(frame([st(1, "open")]));
    l.push(frame([st(1, "done", { proof: "built" })]));
    expect(s.getState().byTicket.t1[0].state).toBe("done");
  });

  it("re-asks when a held ticket is pushed again (an agent changed it through its tools)", () => {
    const l = link();
    createSubtasksStore(l);
    l.push(frame([st(1, "open")]));
    l.push({ type: "ticket", data: JSON.stringify({ id: "t1" }) });
    l.push({ type: "ticket", data: JSON.stringify({ id: "other" }) });
    expect(l.sent.map((e) => e.type)).toEqual(["subtask_list"]);
  });
});

describe("subtasks store: agent changes (SUBTASKS-4)", () => {
  it("takes a frame pushed for an agent's tick with no request, and a ticket push after done re-asks once, not in a loop", () => {
    const l = link();
    const s = createSubtasksStore(l);
    s.getState().ensure("t1");
    l.push(frame([st(1, "open"), st(2, "open"), st(3, "open")]));
    expect(l.sent).toHaveLength(1);
    // the agent ticks #1 through its tools: the daemon pushes the frame, the page asks for nothing
    l.push(frame([st(1, "done", { proof: "ran it" }), st(2, "open"), st(3, "open")]));
    expect(progressOf(s.getState().byTicket.t1).finished).toBe(1);
    expect(l.sent).toHaveLength(1);
    // closing tick: the subtasks frame (completed) and the ticket frame (done) arrive
    l.push({ type: "subtasks", data: JSON.stringify({ ticketId: "t1", subtasks: [st(1, "done"), st(2, "done"), st(3, "waived")], completed: true }) });
    l.push({ type: "ticket", data: JSON.stringify({ id: "t1", status: "done" }) });
    expect(progressOf(s.getState().byTicket.t1)).toMatchObject({ total: 3, finished: 3 });
    expect(l.sent).toHaveLength(2); // one refresh for the ticket push
    l.push(frame([st(1, "done"), st(2, "done"), st(3, "waived")], l.sent[1].requestId));
    expect(l.sent).toHaveLength(2); // its answer asks for nothing more: no loop
  });
});

describe("subtask helpers", () => {
  const list = [st(1, "done"), st(2, "waived"), st(3, "blocked", { reason: "r" }), st(4, "open"), st(5, "open")];
  it("counts done and waived as finished; blocked apart", () => {
    expect(progressOf(list)).toEqual({ total: 5, finished: 2, done: 1, waived: 1, blocked: 1, open: 2 });
    expect(progressOf(undefined).total).toBe(0);
  });
  it("marks the first unfinished step as the current one", () => {
    expect(currentSubtask(list)?.position).toBe(3);
    expect(currentSubtask([st(1, "done")])).toBeUndefined();
  });
  it("turns a pasted numbered list into rows", () => {
    expect(parseSteps("1. Add the table\n2) Wire the frame\n- [ ] Test it\n\n* Ship")).toEqual(["Add the table", "Wire the frame", "Test it", "Ship"]);
    expect(looksLikeList("1. one")).toBe(true);
    expect(looksLikeList("just a title")).toBe(false);
    expect(looksLikeList("a\nb")).toBe(true);
  });
  it("makes a refusal plain", () => {
    expect(plainRefusal('{"message":"a done needs proof"}')).toBe("a done needs proof.");
    expect(plainRefusal("subtask remove: #1 is done: only an open subtask is removed (reopen it first).")).toBe("#1 is done: only an open subtask is removed (reopen it first).");
    expect(plainRefusal("")).toBe("The daemon refused that change.");
  });
});
