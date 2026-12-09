// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// INF-ASK-WAIT-1: the attention store keeps the daemon's activity feed (newest first): loaded with the other lists,
// then every pushed `activity_item` goes on top.
import { describe, expect, it } from "vitest";
import { ACTIVITY_KEPT, createAttentionStore, type AttentionLink, type Envelope } from "../src";

function client(): { link: AttentionLink; sent: Envelope[]; push(env: Envelope): void } {
  const listeners: Array<(env: Envelope) => void> = [];
  const sent: Envelope[] = [];
  return {
    sent,
    link: { sendFrame: (env) => (sent.push(env), true), onFrame: (fn) => (listeners.push(fn), () => undefined) },
    push: (env) => listeners.forEach((l) => l(env)),
  };
}
const item = (id: string, at: number, kind = "started") => ({ id, at, kind, title: `t ${id}` });

describe("activity feed", () => {
  it("asks for the feed on load, keeps it newest first and puts a pushed item on top", () => {
    const c = client();
    const s = createAttentionStore(c.link);
    s.getState().ensureLoaded();
    expect(c.sent.map((e) => e.type)).toContain("activity_list");
    c.push({ type: "activity_items", data: JSON.stringify([item("a", 1), item("b", 2)]) });
    expect(s.getState().activity.map((a) => a.id)).toEqual(["b", "a"]);
    c.push({ type: "activity_item", data: JSON.stringify(item("c", 3, "question")) });
    expect(s.getState().activity.map((a) => a.id)).toEqual(["c", "b", "a"]);
  });

  it("keeps at most ACTIVITY_KEPT items", () => {
    const c = client();
    const s = createAttentionStore(c.link);
    for (let i = 0; i < ACTIVITY_KEPT + 5; i++) c.push({ type: "activity_item", data: JSON.stringify(item(`i${i}`, i)) });
    expect(s.getState().activity.length).toBe(ACTIVITY_KEPT);
    expect(s.getState().activity[0].id).toBe(`i${ACTIVITY_KEPT + 4}`);
  });
});
