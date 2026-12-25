// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// SUBTASKS-2: the progress of a ticket's subtasks: finished (done + waived) in green, the blocked part in red, the rest
// empty. `long` reads "3 of 8 done" (ticket card, ticket window); `short` reads "3/8" (the agent card at sidebar width).
// Hidden when the ticket has no subtasks. Provider- and role-blind: it reads the ticket's list only.
import { progressOf, type Subtask } from "@infantry/client";
import { cn } from "@infantry/ui";
import { useSubtasks } from "./use-subtasks";

export function progressLabel(p: ReturnType<typeof progressOf>, short: boolean): string {
  const base = short ? `${p.finished}/${p.total}` : `${p.finished} of ${p.total} done`;
  return p.blocked ? `${base}${short ? "" : ","} ${p.blocked} blocked` : base;
}

export function SubtaskProgressView({ list, short, className }: { list: readonly Subtask[]; short?: boolean; className?: string }) {
  const p = progressOf(list);
  if (!p.total) return null;
  const pct = (n: number) => `${(n / p.total) * 100}%`;
  const label = progressLabel(p, !!short);
  return (
    <div className={cn("flex min-w-0 items-center gap-2", className)} data-testid="subtask-progress" data-blocked={p.blocked || undefined}>
      <div
        role="progressbar"
        aria-label={`Subtasks: ${progressLabel(p, false)}`}
        aria-valuemin={0}
        aria-valuemax={p.total}
        aria-valuenow={p.finished}
        className="flex h-1.5 min-w-0 flex-1 overflow-hidden rounded-full bg-raised"
      >
        <div className="h-full bg-ok" style={{ width: pct(p.finished) }} />
        <div className="h-full bg-danger" style={{ width: pct(p.blocked) }} />
      </div>
      <span className={cn("shrink-0 text-[10px] leading-4 tabular-nums", p.blocked ? "text-danger" : "text-muted-foreground")}>{label}</span>
    </div>
  );
}

/** The bar for a ticket id (the board card, the agent card). */
export function SubtaskProgress({ ticketId, short, className }: { ticketId: string | null | undefined; short?: boolean; className?: string }) {
  const list = useSubtasks(ticketId);
  return <SubtaskProgressView list={list} short={short} className={className} />;
}
