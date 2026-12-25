// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// The one knowledge, roles and library store of this window, bound to the daemon store's link; the knowledge store
// follows the current project of the projects store.
import { useEffect } from "react";
import { useStore } from "zustand";
import {
  createKnowledgeStore,
  createLibraryStore,
  createRolesStore,
  type KnowledgeActions,
  type KnowledgeState,
  type KnowledgeStore,
  type LibraryActions,
  type LibraryState,
  type LibraryStore,
  type RolesActions,
  type RolesState,
  type RolesStore,
} from "@infantry/client";
import { daemonStore, useDaemon } from "@/daemon/daemon";
import { useProjects, useProjectsLoaded } from "@/components/git/use-projects";
import { roleFaceColor, writeRoleColors } from "@/components/agents/role-color-cache";

let knowledge: KnowledgeStore | null = null;
let roles: RolesStore | null = null;
let library: LibraryStore | null = null;

export function knowledgeStore(): KnowledgeStore {
  return (knowledge ??= createKnowledgeStore(daemonStore().getState()));
}

export function rolesStore(): RolesStore {
  return (roles ??= createRolesStore(daemonStore().getState()));
}

export function libraryStore(): LibraryStore {
  return (library ??= createLibraryStore(daemonStore().getState()));
}

export function useKnowledge<T>(select: (s: KnowledgeState & KnowledgeActions) => T): T {
  return useStore(knowledgeStore(), select);
}

export function useRoles<T>(select: (s: RolesState & RolesActions) => T): T {
  return useStore(rolesStore(), select);
}

export function useLibrary<T>(select: (s: LibraryState & LibraryActions) => T): T {
  return useStore(libraryStore(), select);
}

/** True once the daemon link is open. */
function useLinkOpen(): boolean {
  return useDaemon((s) => s.connection.state) === "open";
}

/** Binds the knowledge store to the current project once the link is open. */
export function useKnowledgeProject(): string | null {
  useProjectsLoaded();
  const open = useLinkOpen();
  const projectId = useProjects((s) => s.currentId);
  useEffect(() => {
    if (open) knowledgeStore().getState().setProject(projectId);
  }, [open, projectId]);
  return projectId;
}

export function useRolesLoaded(): void {
  const open = useLinkOpen();
  useEffect(() => {
    if (open) rolesStore().getState().ensureLoaded();
  }, [open]);
}

/** AVATAR-CONSISTENT-2: waits between role_list retries while the roles stay unloaded (bounded: one try per entry). */
export const ROLES_RETRY_DELAYS_MS = [2_000, 4_000, 8_000, 16_000, 30_000];

/** Asks for the roles, then asks again after each delay while they are still not loaded; returns a cancel. */
export function loadRolesWithRetry(
  store: RolesStore,
  delays: readonly number[] = ROLES_RETRY_DELAYS_MS,
  timer: { set: (fn: () => void, ms: number) => unknown; clear: (h: unknown) => void } = {
    set: (fn, ms) => globalThis.setTimeout(fn, ms),
    clear: (h) => globalThis.clearTimeout(h as ReturnType<typeof setTimeout>),
  },
): () => void {
  let handle: unknown = null;
  const attempt = (i: number): void => {
    if (store.getState().loaded) return;
    store.getState().ensureLoaded();
    if (i < delays.length) handle = timer.set(() => attempt(i + 1), delays[i]);
  };
  attempt(0);
  return () => {
    if (handle !== null) timer.clear(handle);
  };
}

/** Keeps the role colour cache in step with the store, so the next window paints the right colour at once. */
export function cacheRoleColors(store: RolesStore): () => void {
  const write = (s: RolesState): void => {
    if (!s.loaded) return;
    writeRoleColors(Object.fromEntries(Object.values(s.roles).map((r) => [r.id, roleFaceColor(r)])));
  };
  write(store.getState());
  return store.subscribe((s, prev) => {
    if (s.roles !== prev.roles || s.loaded !== prev.loaded) write(s);
  });
}

let rolesAsked: unknown = null;
/** useRolesLoaded for components drawn many times (avatars): asks once per daemon link, not once per mount, and retries. */
export function useRolesLoadedOnce(): void {
  const open = useLinkOpen();
  useEffect(() => {
    if (!open) return;
    const store = rolesStore();
    if (rolesAsked === store) return;
    rolesAsked = store;
    cacheRoleColors(store);
    if (!store.getState().loaded) loadRolesWithRetry(store);
  }, [open]);
}

export function useLibraryLoaded(): void {
  const open = useLinkOpen();
  useEffect(() => {
    if (open) libraryStore().getState().ensureLoaded();
  }, [open]);
}
