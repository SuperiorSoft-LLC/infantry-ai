// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// SUBTASKS-2: the one subtasks store of this window (bound to the daemon link) and the hooks the board, the ticket window,
// the session view and the agent card read it through.
import { useEffect } from "react";
import { useStore } from "zustand";
import { createSubtasksStore, type Subtask, type SubtasksActions, type SubtasksState, type SubtasksStore } from "@infantry/client";
import { daemonStore } from "@/daemon/daemon";

let store: SubtasksStore | null = null;

export function subtasksStore(): SubtasksStore {
  return (store ??= createSubtasksStore(daemonStore().getState()));
}

export function useSubtasksStore<T>(select: (s: SubtasksState & SubtasksActions) => T): T {
  return useStore(subtasksStore(), select);
}

const NONE: Subtask[] = [];

/** A ticket's subtasks (asked for once, then kept live by the daemon's pushes); an empty list without a ticket. */
export function useSubtasks(ticketId: string | null | undefined): Subtask[] {
  const ensure = useSubtasksStore((s) => s.ensure);
  useEffect(() => {
    if (ticketId) ensure(ticketId);
  }, [ticketId, ensure]);
  return useSubtasksStore((s) => (ticketId ? s.byTicket[ticketId] : undefined)) ?? NONE;
}
