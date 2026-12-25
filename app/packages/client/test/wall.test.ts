// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// WALL-OFF-1: the client half of `wall_get` / `wall_set`: the requests it sends, the answer it reads, the refusal it passes on.
import { describe, expect, it } from "vitest";
import { createSessionActions, type Envelope } from "../src";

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

describe("wall for one chat", () => {
  it("asks for the switch and the log", async () => {
    const l = link();
    const p = createSessionActions(l).wall("s1");
    expect(l.sent[0].type).toBe("wall_get");
    expect(JSON.parse(l.sent[0].data)).toEqual({ sessionId: "s1" });
    const answer = { sessionId: "s1", on: false, logPath: "C:/os/Logs/wall/wall.log", log: [] };
    l.push({ type: "wall", data: JSON.stringify(answer), requestId: l.sent[0].requestId });
    expect(await p).toEqual(answer);
  });

  it("turns it on for the chat and reads the new state", async () => {
    const l = link();
    const p = createSessionActions(l).setWall("s1", true);
    expect(l.sent[0].type).toBe("wall_set");
    expect(JSON.parse(l.sent[0].data)).toEqual({ sessionId: "s1", on: true });
    l.push({ type: "wall", data: JSON.stringify({ sessionId: "s1", on: true, logPath: "p", log: ["1 session=s1 event=switch on=true"] }), requestId: l.sent[0].requestId });
    expect((await p).on).toBe(true);
  });

  it("passes the owner-only refusal on", async () => {
    const l = link();
    const p = createSessionActions(l).setWall("s1", true);
    l.push({ type: "error", data: "wall_set refused: paths.wall.enabled needs the owner credential; agents do not hold it", requestId: l.sent[0].requestId });
    await expect(p).rejects.toContain("owner credential");
  });
});
