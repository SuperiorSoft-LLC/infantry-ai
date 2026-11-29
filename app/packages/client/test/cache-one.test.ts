// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// CACHE-ONE-1 (refactor plan #32): the board store owns tickets (a deleted ticket is gone; the daemon store only merges,
// which is why agents now read the board copy), and the launcher's harness list re-asks on `ready`.
import { expect, it } from "vitest";
import { createBoardStore, createLauncherStore, type Envelope } from "../src";

function link() {
  const sent: Envelope[] = [];
  const taps = new Set<(e: Envelope) => void>();
  return { sent, sendFrame: (e: Envelope) => (sent.push(e), true), onFrame: (l: (e: Envelope) => void) => (taps.add(l), () => void taps.delete(l)), push: (e: Envelope) => taps.forEach((t) => t(e)) };
}

it("a deleted ticket leaves the board store, so its pending status is gone", () => {
  const l = link();
  const s = createBoardStore(l);
  l.push({ type: "tickets", data: JSON.stringify([{ id: "ticket-1", title: "A", status: "pending", position: 0 }]) });
  expect(s.getState().tickets["ticket-1"]?.status).toBe("pending");
  l.push({ type: "tickets", data: JSON.stringify([]) });
  expect(s.getState().tickets["ticket-1"]).toBeUndefined();
});

it("the launcher re-asks providers, models and runners on ready", () => {
  const l = link();
  const s = createLauncherStore(l);
  s.getState().ensureLoaded();
  l.push({ type: "ready", data: "" });
  for (const type of ["providers", "models", "runner_admin"]) expect(l.sent.filter((e) => e.type === type)).toHaveLength(2);
});
