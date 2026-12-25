// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// PLAN-MODE-1: the client half of `session_mode`: the request it sends, the answer it reads, and the refusal it passes on.
import { describe, expect, it } from "vitest";
import { APPROVE_PLAN_TEXT, createSessionActions, type Envelope } from "../src";

function link() {
  const sent: Envelope[] = [];
  const taps = new Set<(e: Envelope) => void>();
  return {
    sent,
    sendFrame: (e: Envelope) => (sent.push(e), true),
    onFrame: (l: (e: Envelope) => void) => (taps.add(l), () => void taps.delete(l)),
    push: (e: Envelope) => taps.forEach((t) => t(e)),
  };
}

describe("plan mode", () => {
  it("sends session_mode and reads the answer", async () => {
    const l = link();
    const a = createSessionActions(l);
    const p = a.setMode("s1", "plan");
    expect(l.sent[0].type).toBe("session_mode");
    expect(JSON.parse(l.sent[0].data)).toEqual({ sessionId: "s1", mode: "plan" });
    const answer = { sessionId: "s1", mode: "plan", planMode: true, changed: true, effect: "applies on the next turn" };
    l.push({ type: "session_mode", data: JSON.stringify(answer), requestId: l.sent[0].requestId });
    expect(await p).toEqual(answer);
  });

  it("passes the owner-only refusal on", async () => {
    const l = link();
    const a = createSessionActions(l);
    const p = a.setMode("s1", "normal");
    l.push({ type: "error", data: "session_mode refused: only the owner switches plan mode", requestId: l.sent[0].requestId });
    await expect(p).rejects.toContain("only the owner");
  });

  it("approves with the fixed text", () => {
    expect(APPROVE_PLAN_TEXT).toBe("go ahead with the plan");
  });
});
