// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// WT-CLEAN-1: the "Clean up worktrees" button under the worktree settings. Preview (a dry run) reports what the rules
// would free; Clean up (behind the one confirm dialog) applies them now. The report lists every worktree with why.
import { useState } from "react";
import { createWorktreesStore, gigabytes, type CleanupRow, type WorktreesActions, type WorktreesState, type WorktreesStore } from "@infantry/client";
import { Button, Chip, ConfirmDialog, RefusalBanner } from "@infantry/ui";
import { useStore } from "zustand";
import { daemonStore, useDaemon } from "@/daemon/daemon";
import { SettingsCard } from "./setting-card";

let store: WorktreesStore | null = null;
export const worktreesStore = (): WorktreesStore => (store ??= createWorktreesStore(daemonStore().getState()));
const useWorktrees = <T,>(select: (s: WorktreesState & WorktreesActions) => T): T => useStore(worktreesStore(), select);

/** The tab the worktree settings are declared on (Infantry_Settings module.json); the card is drawn there. */
export const WORKTREES_TAB = "Worktrees";

const LABEL: Record<CleanupRow["action"], string> = { removed: "Removed", buildRemoved: "Build output deleted", skipped: "Skipped" };
const TONE: Record<CleanupRow["action"], "green" | "blue" | "neutral"> = { removed: "green", buildRemoved: "blue", skipped: "neutral" };

export function WorktreeCleanupCard() {
  const report = useWorktrees((s) => s.report);
  const running = useWorktrees((s) => s.running);
  const refusal = useWorktrees((s) => s.refusal);
  const link = useDaemon((s) => s.connection.state);
  const [confirm, setConfirm] = useState(false);
  const run = (dry: boolean) => worktreesStore().getState().cleanup(dry);
  const rows = [...(report?.rows ?? [])].sort((a, b) => b.bytes - a.bytes);
  return (
    <SettingsCard title="Clean up worktrees" applies="worktrees of done or removed tickets and ended sessions; never a live session's, an open ticket's, or unmerged/unpushed work">
      <div className="space-y-2 py-2">
        <RefusalBanner className="mb-0" text={refusal} onDismiss={() => worktreesStore().getState().clearRefusal()} />
        <div className="flex flex-wrap items-center gap-2">
          <Button variant="outline" size="sm" disabled={running || link !== "open"} onClick={() => run(true)}>
            Preview
          </Button>
          <Button variant="destructive" size="sm" disabled={running || link !== "open"} onClick={() => setConfirm(true)}>
            Clean up now
          </Button>
          {running && <span className="text-xs text-muted-foreground">Working… (a big folder can take minutes)</span>}
        </div>
        {report && (
          <div aria-label="Cleanup result" className="space-y-2">
            <p className="text-[13px] font-medium">
              {report.dryRun ? `Preview, nothing deleted: would free ${gigabytes(report.freedBytes)}` : `Freed ${gigabytes(report.freedBytes)}`}
              {` · ${report.removed} removed · ${report.buildCleaned} build output deleted · ${report.skipped} skipped`}
            </p>
            <ul className="max-h-80 divide-y overflow-auto rounded-md border text-xs">
              {rows.map((r) => (
                <li key={r.path} className="flex items-center gap-2 px-2 py-1.5">
                  <Chip tone={TONE[r.action]}>{LABEL[r.action]}</Chip>
                  <span className="w-20 shrink-0 text-right font-mono">{gigabytes(r.bytes)}</span>
                  <span className="min-w-0 flex-1 truncate font-mono" title={r.path}>
                    {r.path}
                  </span>
                  {r.reason && <span className="max-w-[45%] truncate text-muted-foreground" title={r.reason}>{r.reason}</span>}
                </li>
              ))}
            </ul>
          </div>
        )}
      </div>
      <ConfirmDialog
        open={confirm}
        title="Clean up worktrees now?"
        description="Removes each safe worktree (its branch is kept) and deletes build output from the rest, by the rules above. Worktrees with uncommitted, untracked, unmerged or unpushed work are never removed."
        confirmLabel="Clean up"
        onCancel={() => setConfirm(false)}
        onConfirm={() => {
          setConfirm(false);
          run(false);
        }}
      />
    </SettingsCard>
  );
}
