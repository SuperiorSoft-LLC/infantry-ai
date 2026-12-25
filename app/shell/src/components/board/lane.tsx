// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// One lane: a droppable, sortable column of ticket cards. A long lane is virtualized (TanStack Virtual). The header
// collapses a lane to a narrow vertical strip (rotated title and count, BOARD-COLLAPSE-1, as LANE-COLLAPSE-1 did in the
// Kotlin board); the other lanes take the width. Remembered per project in this browser; a collapsed strip still takes drops.
import { useEffect, useState } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";
import { useDroppable } from "@dnd-kit/core";
import { SortableContext, useSortable, verticalListSortingStrategy } from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import { useVirtualizer } from "@tanstack/react-virtual";
import type { BoardTicket } from "@infantry/client";
import { TicketCardView, shortId } from "./ticket-card";
import { isSelectClick, selectionStore } from "./selection";

/** Lanes longer than this render only the cards in view. */
export const VIRTUAL_AFTER = 40;
const ESTIMATE_PX = 96;
const GAP_PX = 8;

export const laneDropId = (status: string) => `lane:${status}`;

const COLLAPSE_KEY = "infantry.board.collapsed";
/** The storage key of a project's collapsed lanes (the bare key when no project is chosen). */
export const collapseKey = (project?: string | null) => (project ? `${COLLAPSE_KEY}.${project}` : COLLAPSE_KEY);
export function readCollapsed(project?: string | null): string[] {
  try {
    const v = JSON.parse(localStorage.getItem(collapseKey(project)) ?? "[]");
    return Array.isArray(v) ? v : [];
  } catch {
    return [];
  }
}
export function writeCollapsed(project: string | null | undefined, status: string, on: boolean) {
  try {
    const set = new Set(readCollapsed(project));
    if (on) set.add(status);
    else set.delete(status);
    localStorage.setItem(collapseKey(project), JSON.stringify([...set]));
  } catch {
    /* storage blocked: the lane still collapses for this view */
  }
}

function SortableCard({ t, onOpen }: { t: BoardTicket; onOpen: (id: string) => void }) {
  const s = useSortable({ id: t.id, data: { status: t.status } });
  return (
    <TicketCardView
      ref={s.setNodeRef as never}
      t={t}
      dragging={s.isDragging}
      style={{ transform: CSS.Translate.toString(s.transform), transition: s.transition }}
      aria-label={`${t.title} (${shortId(t.id)})`}
      onClick={(e) => (isSelectClick(e) ? selectionStore.getState().toggle(t.id) : onOpen(t.id))}
      {...s.attributes}
      {...s.listeners}
    />
  );
}

function VirtualCards({ tickets, onOpen, scroller }: { tickets: BoardTicket[]; onOpen: (id: string) => void; scroller: HTMLDivElement }) {
  const v = useVirtualizer({ count: tickets.length, getScrollElement: () => scroller, estimateSize: () => ESTIMATE_PX + GAP_PX, overscan: 6 });
  return (
    <div style={{ height: v.getTotalSize(), position: "relative" }}>
      {v.getVirtualItems().map((row) => (
        <div key={tickets[row.index].id} data-index={row.index} ref={v.measureElement} style={{ position: "absolute", top: 0, left: 0, width: "100%", transform: `translateY(${row.start}px)`, paddingBottom: GAP_PX }}>
          <SortableCard t={tickets[row.index]} onOpen={onOpen} />
        </div>
      ))}
    </div>
  );
}

/** A collapsed lane: a 40px strip, the lane's name rotated and its count. The whole strip is the expand button. */
export function CollapsedStrip({ title, count, onExpand }: { title: string; count: string | number; onExpand: () => void }) {
  return (
    <button
      type="button"
      onClick={onExpand}
      aria-expanded={false}
      aria-label={`${title}, ${count} tickets, collapsed. Expand`}
      title={`Expand ${title}`}
      className="flex h-full w-full flex-col items-center gap-2 py-1 text-xs font-semibold hover:text-foreground"
    >
      <ChevronRight className="size-3.5 shrink-0" />
      <span className="font-normal text-muted-foreground">{count}</span>
      <span className="whitespace-nowrap [writing-mode:vertical-rl]">{title}</span>
    </button>
  );
}

/** Width classes: an expanded lane shares the row (or fills it in snap mode); a collapsed one is a 40px strip. */
export function laneWidthClass(collapsed: boolean, snap: boolean): string {
  if (collapsed) return "w-10 flex-none";
  return snap ? "basis-full flex-none snap-start" : "min-w-[240px] flex-1 basis-0";
}

export function Lane({ status, title, tickets, total, over, onOpen, project, snap = false }: { status: string; title: string; tickets: BoardTicket[]; total: number; over: boolean; onOpen: (id: string) => void; project?: string | null; snap?: boolean }) {
  const drop = useDroppable({ id: laneDropId(status) });
  // A state ref, not a ref object: the virtualized list mounts before the scroll box is attached, and must re-render once it is
  // (a null scroll element rendered an empty lane under a non-zero count).
  const [scroller, setScroller] = useState<HTMLDivElement | null>(null);
  const filtered = tickets.length !== total;
  const [collapsed, setCollapsed] = useState(() => readCollapsed(project).includes(status));
  useEffect(() => setCollapsed(readCollapsed(project).includes(status)), [project, status]);
  const toggle = () => {
    writeCollapsed(project, status, !collapsed);
    setCollapsed(!collapsed);
  };
  const count = filtered ? `${tickets.length} of ${total}` : total;
  if (collapsed) {
    return (
      <section ref={drop.setNodeRef} aria-label={title} data-over={over || undefined} data-collapsed="true" className={`board-lane flex min-h-0 flex-col rounded-lg border bg-panel/40 p-1 ${laneWidthClass(true, snap)}`}>
        <CollapsedStrip title={title} count={count} onExpand={toggle} />
      </section>
    );
  }
  return (
    <section ref={drop.setNodeRef} aria-label={title} data-over={over || undefined} className={`board-lane flex min-h-0 flex-col gap-2 rounded-lg border bg-panel/40 p-2 ${laneWidthClass(false, snap)}`}>
      <h3 className="flex items-center justify-between px-1 text-xs font-semibold">
        <button type="button" onClick={toggle} aria-expanded={true} className="flex items-center gap-1 hover:text-foreground">
          <ChevronDown className="size-3.5" />
          {title}
        </button>
        <span className="font-normal text-muted-foreground">{count}</span>
      </h3>
      <div ref={setScroller} className="flex min-h-16 flex-1 flex-col gap-2 overflow-y-auto pr-0.5">
        <SortableContext items={tickets.map((t) => t.id)} strategy={verticalListSortingStrategy}>
          {tickets.length === 0 ? (
            <p className="px-1 py-3 text-center text-xs text-muted-foreground">{filtered ? "No match" : "Nothing here"}</p>
          ) : tickets.length > VIRTUAL_AFTER ? (
            scroller ? <VirtualCards tickets={tickets} onOpen={onOpen} scroller={scroller} /> : <p className="px-1 py-3 text-center text-xs text-muted-foreground">Loading…</p>
          ) : (
            tickets.map((t) => <SortableCard key={t.id} t={t} onOpen={onOpen} />)
          )}
        </SortableContext>
      </div>
    </section>
  );
}
