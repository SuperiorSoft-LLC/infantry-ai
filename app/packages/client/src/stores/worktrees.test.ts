import { describe, expect, it } from "vitest";
import type { Envelope } from "../wire";
import { createWorktreesStore, gigabytes, parseCleanup } from "./worktrees";

describe("worktrees cleanup store", () => {
  it("parses a report and refuses anything else", () => {
    expect(parseCleanup('{"dryRun":true,"freedBytes":1073741824,"removed":1,"buildCleaned":0,"skipped":0,"rows":[]}')?.freedBytes).toBe(1073741824);
    expect(parseCleanup("[]")).toBeNull();
    expect(parseCleanup("nope")).toBeNull();
    expect(gigabytes(2147483648)).toBe("2.00 GB");
  });

  it("sends cleanup dry and keeps only its own answer", () => {
    const sent: Envelope[] = [];
    let listener: (e: Envelope) => void = () => {};
    const s = createWorktreesStore({ sendFrame: (e) => (sent.push(e), true), onFrame: (l) => ((listener = l), () => {}) });
    s.getState().cleanup(true);
    expect(sent[0]).toMatchObject({ type: "worktrees", data: "cleanup dry" });
    expect(s.getState().running).toBe(true);
    listener({ type: "worktree", data: '{"freedBytes":5,"rows":[]}', requestId: "someone-else" });
    expect(s.getState().report).toBeNull();
    listener({ type: "worktree", data: '{"dryRun":true,"freedBytes":5,"rows":[]}', requestId: sent[0].requestId });
    expect(s.getState().report?.freedBytes).toBe(5);
    expect(s.getState().running).toBe(false);
  });
});
