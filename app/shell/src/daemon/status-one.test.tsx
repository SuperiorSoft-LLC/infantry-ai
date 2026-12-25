// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// STATUS-ONE-1: one status-to-tone map, busy = isRunning, one working count.
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { STATUS_TONE, StatusDot, statusPillClass, type StatusKind } from "@infantry/ui";
import { isRunning } from "@infantry/client";
import { paneActionOf } from "@/components/session/chat-extras";
import { isWorking, workingCount } from "./agents";

const ALL: StatusKind[] = ["idle", "working", "waiting", "needs-input", "review", "done", "error"];
const COLOUR: Record<string, string> = { green: "ok", blue: "info", amber: "warn", red: "danger" };

describe("one status tone", () => {
  it("the dot and the pill take the same colour for every status", () => {
    for (const s of ALL) {
      const c = COLOUR[STATUS_TONE[s]] ?? "muted-foreground";
      expect(renderToStaticMarkup(<StatusDot status={s} />)).toContain(`bg-${c}`);
      expect(statusPillClass(s)).toContain(c === "muted-foreground" ? "text-muted-foreground" : `text-${c}`);
    }
  });
  it("working is green (no green dot beside a blue chip)", () => {
    expect(STATUS_TONE.working).toBe("green");
  });
});

describe("busy = isRunning", () => {
  it("a needs-input turn is busy, so the pane offers no Start or Resume", () => {
    const r = { state: "WAITING_INPUT", turnActive: false, providerSessionId: "p" } as const;
    expect(isRunning(r)).toBe(true);
    expect(paneActionOf(r, true)).toBeNull();
    expect(paneActionOf({ state: "IDLE", turnActive: false, providerSessionId: "p" }, true)).toBe("resume");
  });
});

describe("one working count", () => {
  it("counts only working agents", () => {
    const list = ALL.map((status) => ({ status }));
    expect(workingCount(list)).toBe(1);
    expect(list.filter(isWorking).map((a) => a.status)).toEqual(["working"]);
  });
});
