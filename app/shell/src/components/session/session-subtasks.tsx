// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// SUBTASKS-2 (item 7): the session's ticket subtasks as a live checklist in the row area next to the chat, above the
// background-jobs row it sits beside (it reuses that row's slot and look). Done ones are ticked with their proof on
// hover; the open one is marked current; a session with no ticket, or a ticket with no subtasks, shows nothing.
import { useState } from "react";
import { Check, ChevronDown, ChevronRight, ListChecks, Minus, OctagonAlert } from "lucide-react";
import { currentSubtask, type Subtask } from "@infantry/client";
import { cn } from "@infantry/ui";
import { useDaemon } from "@/daemon/daemon";
import { SubtaskProgressView } from "@/components/board/subtask-progress";
import { useSubtasks } from "@/components/board/use-subtasks";

export function SubtaskChecklistView({ list }: { list: readonly Subtask[] }) {
  const [open, setOpen] = useState(true);
  // A row opens on click to show its proof or reason (the hover title says the same).
  const [shown, setShown] = useState<Record<string, boolean>>({});
  if (!list.length) return null;
  const cur = currentSubtask(list);
  return (
    <div className="space-y-1 px-4 pt-2 text-[11px]" aria-label="Ticket subtasks" data-testid="session-subtasks">
      <button type="button" onClick={() => setOpen(!open)} aria-expanded={open} className="flex w-full items-center gap-1.5 text-muted-foreground hover:text-foreground">
        {open ? <ChevronDown className="size-3" /> : <ChevronRight className="size-3" />}
        <ListChecks className="size-3" />
        <span>Subtasks</span>
        <SubtaskProgressView list={list} short className="ml-1 max-w-[12rem] flex-1" />
      </button>
      {open && (
        <ul className="max-h-40 space-y-0.5 overflow-y-auto pl-4">
          {list.map((s) => {
            const detail = s.state === "done" ? (s.proof ? `proof: ${s.proof}` : "") : s.reason ? `${s.state}: ${s.reason}` : s.text;
            const isCurrent = s.id === cur?.id && s.state === "open";
            return (
              <li key={s.id} data-state={s.state} data-current={s.id === cur?.id || undefined} title={detail || undefined}>
                <button
                  type="button"
                  disabled={!detail}
                  onClick={() => setShown({ ...shown, [s.id]: !shown[s.id] })}
                  aria-expanded={detail ? !!shown[s.id] : undefined}
                  className={cn("flex w-full items-start gap-1.5 text-left", s.state === "waived" && "text-muted-foreground line-through", s.state === "blocked" && "text-danger", isCurrent && "font-medium text-info")}
                >
                  <span className="mt-0.5 size-3 shrink-0">{s.state === "done" ? <Check className="size-3 text-ok" /> : s.state === "blocked" ? <OctagonAlert className="size-3" /> : s.state === "waived" ? <Minus className="size-3" /> : <span className="block size-2.5 rounded-sm border" />}</span>
                  <span className="min-w-0 break-words">{isCurrent ? `${s.title} · current` : s.title}</span>
                </button>
                {detail && shown[s.id] && <p className="break-words pl-[1.125rem] text-muted-foreground">{detail}</p>}
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}

export function SessionSubtasks({ sessionId }: { sessionId: string }) {
  const ticketId = useDaemon((s) => s.sessions[sessionId]?.record.ticketId) as string | undefined;
  const list = useSubtasks(ticketId);
  return ticketId ? <SubtaskChecklistView list={list} /> : null;
}
