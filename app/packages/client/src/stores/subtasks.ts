// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// SUBTASKS-2: a ticket's subtasks as the page holds them. `subtask_list` / `subtask_act` answer `subtasks`
// `{ticketId, subtasks, completed}`; the daemon pushes that frame to every client after a change, so the lists stay live.
// A refusal (the SUBTASKS-1 rules) comes back as an `error` frame; it is kept per ticket as one plain sentence.
import { createStore, type StoreApi } from "zustand/vanilla";
import { Frame, json, type Envelope } from "../wire";
import type { BoardLink } from "./board";

export type SubtaskState = "open" | "done" | "blocked" | "waived";

/** A subtask as the `subtasks` frame carries it. */
export interface Subtask {
  id: string;
  ticketId: string;
  position: number;
  title: string;
  text: string;
  state: SubtaskState;
  proof?: string | null;
  reason?: string | null;
  changedBy: string;
  changedAt: number;
  createdAt: number;
}

/** What a `subtask_act` frame may carry (SubtaskAct). */
export interface SubtaskActDraft {
  action: "add" | "update" | "done" | "block" | "waive" | "reopen" | "remove";
  subtaskId?: string;
  title?: string;
  text?: string;
  proof?: string;
  reason?: string;
}

export interface SubtaskProgress {
  total: number;
  /** done + waived: the steps that no longer hold the ticket back. */
  finished: number;
  done: number;
  waived: number;
  blocked: number;
  open: number;
}

export function progressOf(list: readonly Subtask[] | undefined): SubtaskProgress {
  const c = { total: 0, finished: 0, done: 0, waived: 0, blocked: 0, open: 0 };
  for (const s of list ?? []) {
    c.total += 1;
    if (s.state === "done") (c.done += 1, (c.finished += 1));
    else if (s.state === "waived") (c.waived += 1, (c.finished += 1));
    else if (s.state === "blocked") c.blocked += 1;
    else c.open += 1;
  }
  return c;
}

/** The one the worker is on: the first step not finished (blocked counts: it is what holds the ticket). */
export function currentSubtask(list: readonly Subtask[] | undefined): Subtask | undefined {
  return (list ?? []).filter((s) => s.state === "open" || s.state === "blocked").sort((a, b) => a.position - b.position)[0];
}

/** Lines of a pasted numbered list (`1.`, `2)`, `- `, `- [ ]`) as titles; plain lines count too once there is a list. */
export function parseSteps(text: string): string[] {
  const lines = text.split(/\r?\n/).map((l) => l.trim()).filter(Boolean);
  const marker = /^(?:\d+\s*[.)]|[-*•]\s*(?:\[[ xX]\])?)\s+/;
  const stripped = lines.map((l) => l.replace(marker, "").trim()).filter(Boolean);
  return stripped;
}

/** True when [text] looks like a list: more than one line, or one line with a list marker. */
export function looksLikeList(text: string): boolean {
  const lines = text.split(/\r?\n/).map((l) => l.trim()).filter(Boolean);
  return lines.length > 1 || /^(?:\d+\s*[.)]|[-*•]\s*(?:\[[ xX]\])?)\s+\S/.test(lines[0] ?? "");
}

/** A daemon refusal as one plain sentence: no frame names, no JSON, ends with a full stop. */
export function plainRefusal(raw: string): string {
  let m = raw.trim();
  try {
    const o = JSON.parse(m) as { message?: string; error?: string };
    m = o.message ?? o.error ?? m;
  } catch {
    /* plain text already */
  }
  m = m.replace(/^(subtask_act|subtask_list)\s*(refused)?:?\s*/i, "").replace(/^subtask [a-z_]+:\s*/i, "").replace(/\s+/g, " ").trim();
  if (!m) return "The daemon refused that change.";
  return /[.!?]$/.test(m) ? m : `${m}.`;
}

export interface SubtasksState {
  byTicket: Record<string, Subtask[]>;
  /** The ticket's last refusal, shown as a sentence until the next successful change or `clearRefusal`. */
  refusal: Record<string, string>;
}
export interface SubtasksActions {
  /** Ask for [ticketId]'s subtasks once. */
  ensure(ticketId: string): void;
  /** Ask again (after a ticket push). */
  refresh(ticketId: string): void;
  act(ticketId: string, draft: SubtaskActDraft): void;
  clearRefusal(ticketId: string): void;
  dispose(): void;
}
export type SubtasksStore = StoreApi<SubtasksState & SubtasksActions>;

export function createSubtasksStore(link: BoardLink): SubtasksStore {
  let counter = 0;
  /** Request id -> ticket, so an `error` frame lands on the ticket whose change it refused. */
  const mine = new Map<string, string>();
  const asked = new Set<string>();
  return createStore<SubtasksState & SubtasksActions>()((set, get) => {
    const off = link.onFrame((env: Envelope) => {
      if (env.type === Frame.SUBTASKS) {
        const p = json<{ ticketId: string; subtasks: Subtask[] }>(env.data);
        if (!p?.ticketId) return;
        asked.add(p.ticketId);
        const refusal = { ...get().refusal };
        delete refusal[p.ticketId];
        if (env.requestId) mine.delete(env.requestId);
        set({ byTicket: { ...get().byTicket, [p.ticketId]: [...p.subtasks].sort((a, b) => a.position - b.position) }, refusal });
      } else if (env.type === Frame.ERROR && env.requestId && mine.has(env.requestId)) {
        const id = mine.get(env.requestId) as string;
        mine.delete(env.requestId);
        set({ refusal: { ...get().refusal, [id]: plainRefusal(env.data) } });
      } else if (env.type === Frame.TICKET) {
        // A ticket push can follow a change an agent made through its tools: re-ask for the ones the page holds.
        const t = json<{ id?: string }>(env.data);
        if (t?.id && get().byTicket[t.id]) get().refresh(t.id);
      }
    });
    const send = (ticketId: string, type: string, data: string): void => {
      counter += 1;
      const requestId = `subtask:${Date.now().toString(36)}-${counter.toString(36)}`;
      mine.set(requestId, ticketId);
      if (!link.sendFrame({ type, data, requestId })) {
        mine.delete(requestId);
        set({ refusal: { ...get().refusal, [ticketId]: "The daemon link is down, so the change was not sent." } });
      }
    };
    return {
      byTicket: {},
      refusal: {},
      ensure(ticketId) {
        if (asked.has(ticketId)) return;
        asked.add(ticketId);
        send(ticketId, Frame.SUBTASK_LIST, ticketId);
      },
      refresh(ticketId) {
        send(ticketId, Frame.SUBTASK_LIST, ticketId);
      },
      act(ticketId, draft) {
        send(ticketId, Frame.SUBTASK_ACT, JSON.stringify({ ticketId, ...draft }));
      },
      clearRefusal(ticketId) {
        const r = { ...get().refusal };
        delete r[ticketId];
        set({ refusal: r });
      },
      dispose() {
        off();
      },
    };
  });
}
