// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// The one projects + git store of this window, bound to the daemon store's link.
import { useEffect } from "react";
import { useStore } from "zustand";
import { createProjectsStore, type CurrentProjectMemory, type ProjectsActions, type ProjectsState, type ProjectsStore } from "@infantry/client";
import { daemonStore, useDaemon } from "@/daemon/daemon";

let store: ProjectsStore | null = null;

/** PROJECTS-CURRENT-1: the current project id, kept per device (every window of this app shares it). */
export const CURRENT_PROJECT_KEY = "infantry.project.current";

export const deviceCurrentProject: CurrentProjectMemory = {
  load() {
    try { return localStorage.getItem(CURRENT_PROJECT_KEY); } catch { return null; }
  },
  save(id) {
    try {
      if (id) localStorage.setItem(CURRENT_PROJECT_KEY, id);
      else localStorage.removeItem(CURRENT_PROJECT_KEY);
    } catch { /* storage off (private mode, quota): the choice lasts this window only */ }
  },
};

/** PROJECTS-CURRENT-1: a project picked in another window becomes this window's current project too. */
export function followCurrentProject(projects: ProjectsStore): () => void {
  if (typeof window === "undefined") return () => {};
  const on = (e: StorageEvent) => {
    if (e.key !== CURRENT_PROJECT_KEY || !e.newValue) return;
    if (projects.getState().projects.some((p) => p.id === e.newValue)) projects.getState().select(e.newValue);
  };
  window.addEventListener("storage", on);
  return () => window.removeEventListener("storage", on);
}

export function projectsStore(): ProjectsStore {
  if (!store) {
    store = createProjectsStore(daemonStore().getState(), deviceCurrentProject);
    loadProjectsOnLinkOpen(store);
    followCurrentProject(store);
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
