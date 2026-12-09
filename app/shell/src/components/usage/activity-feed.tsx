// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// INF-ASK-WAIT-1 (owner 2026-12-08: "I need to see every piece of activity that happens"): the daemon's live activity feed
// in the Attention tab, newest first: worker starts, questions (and who answered them), waits, done, failures, restarts
// and ticket comments. Reuses the Attention tab's section and row look (SectionLabel, Chip, the bordered card row);
// the items come from the attention store (`activity_list` / `activity_item`), no store of its own.
import { useState } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";
import type { ActivityItem } from "@infantry/client";
import { Chip, SectionLabel, cn } from "@infantry/ui";

/** How many items show before "Show all". */
const SHOWN = 30;

const TONE: Record<string, string> = {
  failed: "border-danger/50",
  question: "border-warn/50",
  waiting: "border-warn/30",
  done: "border-success/40",
};

function when(at: number): string {
  return new Date(at).toLocaleTimeString();
}

export function ActivityFeed({ items }: { items: ActivityItem[] }) {
  const [open, setOpen] = useState(true);
  const [all, setAll] = useState(false);
  const list = all ? items : items.slice(0, SHOWN);
  return (
    <section>
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className="flex w-full items-center gap-1 text-left">
        {open ? <ChevronDown className="size-3.5" /> : <ChevronRight className="size-3.5" />}
        <SectionLabel>Activity ({items.length})</SectionLabel>
      </button>
      {open && (
        <ul className="mt-2 space-y-1.5" aria-label="Activity">
          {list.map((a) => (
            <li key={a.id} className={cn("rounded-lg border bg-card px-3 py-2", TONE[a.kind])}>
              <div className="flex items-center gap-1.5">
                <Chip mono className="h-5 shrink-0 text-[10px]">{a.kind}</Chip>
                <p className="min-w-0 flex-1 truncate text-[13px]">{a.title}</p>
                <span className="shrink-0 text-[11px] text-muted-foreground">{when(a.at)}</span>
              </div>
              {a.detail && <p className="mt-0.5 line-clamp-2 text-xs text-muted-foreground">{a.detail}</p>}
              {a.by && <p className="mt-0.5 text-[11px] text-muted-foreground">by {a.by}</p>}
            </li>
          ))}
          {!all && items.length > SHOWN && (
            <li>
              <button type="button" onClick={() => setAll(true)} className="text-xs text-muted-foreground hover:text-foreground">
                Show all {items.length}
              </button>
            </li>
          )}
        </ul>
      )}
    </section>
  );
}
