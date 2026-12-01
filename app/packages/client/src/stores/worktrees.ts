// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// WT-CLEAN-1: the one-shot "Clean up worktrees". Sends `worktrees` with data `cleanup` (or `cleanup dry`) and keeps
// the daemon's answer (`worktree`, a JSON report: bytes freed, and every worktree removed, cleaned or skipped with why).
import { createStore, type StoreApi } from "zustand/vanilla";
import type { Envelope } from "../wire";
import { requester, type FrameLink } from "./link";

export interface CleanupRow {
  path: string;
  branch: string | null;
  ticketId: string | null;
  action: "removed" | "buildRemoved" | "skipped";
  bytes: number;
  reason: string | null;
}

export interface CleanupReport {
  dryRun: boolean;
  freedBytes: number;
  removed: number;
  buildCleaned: number;
  skipped: number;
  rows: CleanupRow[];
}

export interface WorktreesState {
  report: CleanupReport | null;
  running: boolean;
  refusal: string | null;
}

export interface WorktreesActions {
  /** Run the cleanup; `dry` only reports what it would free. */
  cleanup(dry: boolean): void;
  clearRefusal(): void;
  dispose(): void;
}

export type WorktreesStore = StoreApi<WorktreesState & WorktreesActions>;

/** The daemon's answer as a report, or null when it is not one. */
export function parseCleanup(data: string): CleanupReport | null {
  try {
    const r = JSON.parse(data) as Partial<CleanupReport>;
    if (!r || typeof r !== "object" || typeof r.freedBytes !== "number" || !Array.isArray(r.rows)) return null;
    return { dryRun: !!r.dryRun, freedBytes: r.freedBytes, removed: r.removed ?? 0, buildCleaned: r.buildCleaned ?? 0, skipped: r.skipped ?? 0, rows: r.rows };
  } catch {
    return null;
  }
}

/** Bytes as GB with two decimals (the CLI prints the same). */
export const gigabytes = (bytes: number): string => `${(bytes / 1_073_741_824).toFixed(2)} GB`;

export function createWorktreesStore(link: FrameLink): WorktreesStore {
  return createStore<WorktreesState & WorktreesActions>()((set) => {
    const req = requester(link, "worktrees", (why) => set({ refusal: why, running: false }));
    const off = link.onFrame((env: Envelope) => {
      if (env.type === "worktree") {
        if (!req.settle(env)) return;
        const report = parseCleanup(env.data);
        set(report ? { report, running: false, refusal: null } : { running: false, refusal: "worktrees: the daemon's answer is not a cleanup report" });
      } else if (env.type === "error" && req.settle(env)) {
        set({ refusal: env.data, running: false });
      }
    });
    return {
      report: null,
      running: false,
      refusal: null,
      cleanup(dry) {
        set({ running: true, refusal: null });
        req.send("worktrees", dry ? "cleanup dry" : "cleanup");
      },
      clearRefusal: () => set({ refusal: null }),
      dispose: off,
    };
  });
}
