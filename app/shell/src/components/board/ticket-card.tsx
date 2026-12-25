// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// One ticket card: id, kind chip, title, role icon, epic, assignee, and the lane's actions (To Do: Start; In Progress:
// To review; Pending: Done / Back; Done: Reopen; Backlog: To do). The lane makes it draggable; the action buttons
// stop the pointer so a press is not a drag.
import type { BoardTicket } from "@infantry/client";
import { Flag } from "lucide-react";
import { assigneeOf } from "@infantry/client";
import { Chip, cn, type Tone } from "@infantry/ui";
import { daemonStore } from "@/daemon/daemon";
import { useBoard } from "./use-board";
import { RoleIcon } from "@/components/agents/role-icon";
import { PluginSlot, useSlotFills } from "@/plugins/web-plugins";
import { CardStateChips } from "./card-chips";
import { useSelection } from "./selection";
import { SubtaskProgress } from "./subtask-progress";

const kindTone: Record<string, Tone> = { defect: "red", enhancement: "blue", performance: "amber", hardening: "amber" };

/** `ticket-e27e18e0` -> `e27e18e0` (the ids the board shows and filters on). */
export function shortId(id: string): string {
  return id.replace(/^(ticket|epic)-/, "").slice(0, 8);
}

export function kindOf(t: BoardTicket): string {
  return t.ticketType ?? "ticket";
}

type Act = { label: string; to?: string; start?: true };
const ACTIONS: Record<string, Act[]> = {
  backlog: [{ label: "To do", to: "todo" }],
  todo: [{ label: "Start", start: true }],
  in_progress: [{ label: "To review", to: "pending" }],
  pending: [{ label: "Done", to: "done" }, { label: "Back", to: "in_progress" }],
  done: [{ label: "Reopen", to: "todo" }],
};
let starts = 0;

function CardActions({ t }: { t: BoardTicket }) {
  const move = useBoard((s) => s.move);
  const acts = ACTIONS[t.status] ?? [];
  if (!acts.length) return null;
  const run = (a: Act) =>
    a.start
      ? daemonStore().getState().sendFrame({ type: "ticket_start", data: JSON.stringify({ id: t.id }), requestId: `ui:start:${(starts += 1).toString(36)}` })
      : a.to && move(t.id, a.to);
  return (
    <div className="flex gap-1.5" onPointerDown={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
      {acts.map((a) => (
        <button
          key={a.label}
          type="button"
          onClick={(e) => (e.stopPropagation(), run(a))}
          aria-label={`${a.label}: ${t.title}`}
          className="rounded-md border px-1.5 text-[11px] leading-5 text-muted-foreground hover:border-info/50 hover:text-foreground"
        >
          {a.label}
        </button>
      ))}
    </div>
  );
}

export function TicketCardView({ t, dragging, overlay, ...rest }: { t: BoardTicket; dragging?: boolean; overlay?: boolean } & React.ComponentProps<"article">) {
  const who = assigneeOf(t);
  // Web UI plugins' badges (the `card.badge` slot, WEBUI-1), after the card's own chips.
  const badges = useSlotFills("card.badge");
  const selected = useSelection((s) => s.ids.includes(t.id));
  // BOARD-CHECKOUT-1: a checkout is a slim flag strip; it drags and orders like any card.
  if (t.ticketType === "checkpoint" || t.ticketType === "checkout") {
    return (
      <article
        {...rest}
        data-dragging={dragging || undefined}
        className={cn("board-card flex items-center gap-2 rounded-md border border-dashed border-warn/60 bg-warn/10 px-3 py-1.5 text-left", overlay && "board-overlay", rest.className)}
      >
        <Flag className="size-3.5 shrink-0 text-warn" aria-hidden />
        {/* BOARD-VISUAL-1: wraps to two lines (a one-line truncate cut "Release candidate 0.9 ready" in a normal lane); the full title on hover. */}
        <span title={t.title} className="line-clamp-2 min-w-0 flex-1 break-words text-xs font-medium">{t.title}</span>
        <span className="font-mono text-[10px] text-muted-foreground">{t.status === "done" ? "reached" : "checkpoint"}</span>
        {!overlay && t.status === "todo" && <CardActions t={t} />}
      </article>
    );
  }
  return (
    <article
      {...rest}
      data-dragging={dragging || undefined}
      data-selected={(selected && !overlay) || undefined}
      aria-selected={overlay ? undefined : selected}
      className={cn("board-card space-y-2 rounded-lg border bg-card p-3 text-left hover:border-info/40", overlay && "board-overlay", selected && !overlay && "ring-2 ring-info", rest.className)}
    >
      <div className="flex flex-wrap items-center gap-2">
        <span className="font-mono text-[11px] text-info">{shortId(t.id)}</span>
        <Chip tone={kindTone[kindOf(t)] ?? "neutral"}>{kindOf(t)}</Chip>
        {t.wontFix && <Chip>won't fix</Chip>}
        {(t.heldBy?.length ?? 0) > 0 && <Chip tone="amber">held</Chip>}
        {!overlay && <CardStateChips t={t} />}
        <PluginSlot fills={badges} props={{ ticket: t }} frame="badge" />
      </div>
      <p className="text-[13px] leading-5 font-medium break-words">{t.title}</p>
      <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
        {t.role && (
          <span className="inline-flex items-center gap-1">
            <RoleIcon roleId={t.role} className="size-3" /> {t.role}
          </span>
        )}
        {t.epicId && <Chip>{shortId(t.epicId)}</Chip>}
        {who && <span className="ml-auto max-w-[45%] truncate text-ok">{who}</span>}
      </div>
      {!overlay && <SubtaskProgress ticketId={t.id} />}
      {!overlay && <CardActions t={t} />}
    </article>
  );
}
