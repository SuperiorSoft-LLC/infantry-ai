// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// The one projects + git store of this window, bound to the daemon store's link.
import { useEffect } from "react";
import { useStore } from "zustand";
import { createProjectsStore, type ProjectsActions, type ProjectsState, type ProjectsStore } from "@infantry/client";
import { daemonStore, useDaemon } from "@/daemon/daemon";

let store: ProjectsStore | null = null;

export function projectsStore(): ProjectsStore {
  if (!store) {
    store = createProjectsStore(daemonStore().getState());
    loadProjectsOnLinkOpen(store);
  }
  return store;
}

/**
 * POPOUT-PROJECTS-1: the store loads itself whenever the link opens, in EVERY window. It used to wait for a component
 * calling `useProjectsLoaded`; a pop-out mounts none, and a store made after the link's `ready` missed the list the
 * daemon store asked for, so the composer said "Syncing…" for good.
 */
export function loadProjectsOnLinkOpen(projects: ProjectsStore): () => void {
  const link = daemonStore();
  let last = link.getState().connection.state;
  if (last === "open") projects.getState().ensureLoaded();
  return link.subscribe((s) => {
    const now = s.connection.state;
    if (now === last) return;
    last = now;
    if (now === "open") projects.getState().ensureLoaded();
  });
}

export function useProjects<T>(select: (s: ProjectsState & ProjectsActions) => T): T {
  return useStore(projectsStore(), select);
}

/** Loads the project list once the link is open. */
export function useProjectsLoaded(): void {
  const link = useDaemon((s) => s.connection.state);
  useEffect(() => {
    if (link === "open") projectsStore().getState().ensureLoaded();
  }, [link]);
}
