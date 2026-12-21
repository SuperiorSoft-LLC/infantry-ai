// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// SUBTASKS-2: the checklist, the progress bar, the creation rows and the session checklist, rendered with the real store
// bound to a recorded link (no socket). Rendering is server-side (the shell has no DOM); clicks are covered in the store test.
import { describe, expect, it, vi } from "vitest";
import { createElement } from "react";
import { renderToString } from "react-dom/server";
import type { Envelope, Subtask } from "@infantry/client";

const taps = new Set<(e: Envelope) => void>();
const sent: Envelope[] = [];
vi.mock("@/daemon/daemon", () => ({
  daemonStore: () => ({ getState: () => ({ sendFrame: (e: Envelope) => (sent.push(e), true), onFrame: (l: (e: Envelope) => void) => (taps.add(l), () => void taps.delete(l)) }) }),
  useDaemon: () => undefined,
}));

import { SubtaskChecklistPanel } from "./subtask-checklist";
import { SubtaskProgressView, progressLabel } from "./subtask-progress";
import { SubtaskRowsField, applyPaste } from "./subtask-rows";
import { subtasksStore } from "./use-subtasks";
import { SubtaskChecklistView } from "@/components/session/session-subtasks";
import { progressOf } from "@infantry/client";
import checklistSrc from "./subtask-checklist.tsx?raw";
import rowsSrc from "./subtask-rows.tsx?raw";

const st = (position: number, state: Subtask["state"], extra: Partial<Subtask> = {}): Subtask => ({ id: `s${position}`, ticketId: "t1", position, title: `Step ${position}`, text: "", state, changedBy: "backend-1", changedAt: 1_700_000_000_000, createdAt: 1, ...extra });
const push = (list: Subtask[]) => taps.forEach((t) => t({ type: "subtasks", data: JSON.stringify({ ticketId: "t1", subtasks: list, completed: false }) }));
const render = (list?: Subtask[], refusal?: string) => renderToString(createElement(SubtaskChecklistPanel, { ticketId: "t1", list: list ?? subtasksStore().getState().byTicket.t1 ?? [], refusal: refusal ?? subtasksStore().getState().refusal.t1 }));
const mixed = [st(1, "done", { proof: "tests green" }), st(2, "waived", { reason: "not needed here" }), st(3, "blocked", { reason: "waiting for the key" }), st(4, "open"), st(5, "open")];

describe("progress bar", () => {
  it("is hidden with no subtasks", () => {
    expect(renderToString(createElement(SubtaskProgressView, { list: [] }))).toBe("");
  });
  it("reads '3 of 8 done' long and '3/8' short", () => {
    const eight = Array.from({ length: 8 }, (_, i) => st(i + 1, i < 3 ? "done" : "open", i < 3 ? { proof: "p" } : {}));
    expect(renderToString(createElement(SubtaskProgressView, { list: eight }))).toContain("3 of 8 done");
    expect(renderToString(createElement(SubtaskProgressView, { list: eight, short: true }))).toContain(">3/8<");
  });
  it("shows the blocked part in red and counts waived as finished", () => {
    const html = renderToString(createElement(SubtaskProgressView, { list: mixed }));
    expect(html).toContain("bg-danger");
    expect(html).toContain("2 of 5 done, 1 blocked");
    expect(progressLabel(progressOf(mixed), true)).toBe("2/5 1 blocked");
  });
  it("is full when every one is done or waived", () => {
    const html = renderToString(createElement(SubtaskProgressView, { list: [st(1, "done", { proof: "x" }), st(2, "waived", { reason: "y" })], short: true }));
    expect(html).toContain("aria-valuenow=\"2\"");
    expect(html).toContain(">2/2<");
  });
});

describe("ticket window checklist", () => {
  it("asks for the list once, then shows state, proof, reason, who and the current step", () => {
    subtasksStore().getState().ensure("t1");
    expect(sent.map((e) => e.type)).toEqual(["subtask_list"]);
    push(mixed);
    const html = render();
    expect(html).toContain("Proof: tests green");
    expect(html).toContain("Blocked: waiting for the key");
    expect(html).toContain("Waived: not needed here");
    expect(html).toContain("backend-1");
    expect(html).toContain("border-danger/60");
    expect(html).toContain("line-through");
    // the first unfinished step (the blocked one) holds the ticket; the first OPEN one after it is not "current"
    expect(html.match(/data-current/g)?.length).toBe(1);
  });
  it("offers the right actions per state", () => {
    push(mixed);
    const html = render();
    for (const a of ["Done", "Block", "Waive", "Reopen", "Edit", "Remove"]) expect(html).toContain(`>${a}<`);
    expect(html).toContain('aria-label="New subtask"');
  });
  it("shows a refusal as a plain sentence", () => {
    push(mixed);
    subtasksStore().getState().act("t1", { action: "waive", subtaskId: "s4", reason: "x" });
    const rid = sent[sent.length - 1].requestId;
    taps.forEach((t) => t({ type: "error", requestId: rid, data: "subtask_act refused: only the PM or the owner may waive a subtask" }));
    expect(render()).toContain("only the PM or the owner may waive a subtask.");
  });
  it("goes live: a pushed frame changes the rendered list", () => {
    push([st(1, "open")]);
    expect(render()).not.toContain("Proof:");
    push([st(1, "done", { proof: "built it" })]);
    expect(render()).toContain("Proof: built it");
  });
});

describe("new ticket rows", () => {
  it("a pasted numbered list becomes rows", () => {
    expect(applyPaste([], -1, "1. Add table\n2. Wire frame\n3. Test")).toEqual(["Add table", "Wire frame", "Test"]);
    expect(applyPaste(["keep", ""], 1, "1. a\n2. b")).toEqual(["keep", "a", "b"]);
    expect(applyPaste(["keep"], 0, "- [ ] a\n- [ ] b")).toEqual(["keep", "a", "b"]);
    expect(applyPaste([], -1, "just words")).toBeNull();
  });
  it("renders one numbered input per step", () => {
    const html = renderToString(createElement(SubtaskRowsField, { rows: ["a", "b"], onChange: () => {} }));
    expect(html).toContain('aria-label="Subtask 1"');
    expect(html).toContain('aria-label="Subtask 2"');
    expect(html).toContain("paste a numbered list");
  });
});

describe("session checklist", () => {
  it("shows nothing without subtasks", () => {
    expect(renderToString(createElement(SubtaskChecklistView, { list: [] }))).toBe("");
  });
  it("ticks done ones (proof on hover), marks the open one current, greys waived, reds blocked", () => {
    const html = renderToString(createElement(SubtaskChecklistView, { list: [st(1, "done", { proof: "ran it" }), st(2, "waived", { reason: "skip" }), st(3, "open"), st(4, "blocked", { reason: "key" })] }));
    expect(html).toContain('title="proof: ran it"');
    expect(html).toContain("Step 3 · current");
    expect(html).toContain("line-through");
    expect(html).toContain("text-danger");
    expect(html).toContain('title="blocked: key"');
  });
});

describe("inside the ticket form", () => {
  it("no checklist or row button submits the ticket form (every <Button> and <button> says type=\"button\")", () => {
    for (const [f, src] of [["subtask-checklist.tsx", checklistSrc], ["subtask-rows.tsx", rowsSrc]] as const) {
      for (const m of src.matchAll(/<(Button|button)\b[^>]*?>/gs)) expect(m[0], `${f}: ${m[0].slice(0, 60)}`).toContain('type="button"');
    }
  });
  it("renders every action button of the panel as type=button", () => {
    const html = render(mixed, undefined);
    const buttons = html.match(/<button\b[^>]*>/g) ?? [];
    expect(buttons.length).toBeGreaterThan(8);
    for (const b of buttons) expect(b).toContain('type="button"');
  });
});
