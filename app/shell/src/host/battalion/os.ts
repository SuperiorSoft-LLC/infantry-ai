// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// BOS-8: the pure half of the battalion host (no Tauri import), tested without a window.
import { daemonGetRefusal, type DaemonAt, type Host, type HostEndpoint } from "@infantry/client";

/** `os_app_status` (docs/commands.md): state, and the url the app's server listens on. */
export interface OsAppStatus {
  id: string;
  state: string;
  url: string | null;
  lastError?: string | null;
}

/** An OS app id: `[a-z0-9-]{2,63}`. */
const APP_ID = /^[a-z0-9-]{2,63}$/;

/** The id of window label `app-<id>`; null for `main`, `login` and anything else. */
export function appIdOfLabel(label: string | null | undefined): string | null {
  if (!label?.startsWith("app-")) return null;
  const id = label.slice(4);
  return APP_ID.test(id) ? id : null;
}

/** The daemon the OS runs for this app: its http url as the WebSocket. Throws a readable reason while it is not running. */
export function endpointOf(st: OsAppStatus): HostEndpoint {
  if (!st.url) throw new Error(st.lastError ? `The app is not running: ${st.lastError}` : `The app is not running (state: ${st.state}).`);
  return { url: `${st.url.replace(/^http/, "ws").replace(/\/+$/, "")}/ws`, token: null, stress: false, mode: "daemon" };
}

type DaemonGet = Host["daemonGet"];

/**
 * INFANTRY-PLUGINS-1: a plugin's file, read at this page's OWN address. The daemon listens on another port than the page, so a
 * fetch to it carries an Origin header, and the daemon refuses every one of those (it is no browser API; that rule stays). At the
 * page's own address BattalionOS passes what is no file of the page on to the app's program (docs/remote-apps.md of the OS), and a
 * browser sends no Origin there. The cookie goes along (that address lets nobody in without it at a server or through a link), the
 * token does not. An OS from before that has no such file there, or answers with a page: then [direct], the way it was.
 */
export function daemonGetAtOwnAddress(direct: DaemonGet, get: typeof fetch = (...a) => fetch(...a)): DaemonGet {
  return async (path: string, at: DaemonAt) => {
    const refused = daemonGetRefusal(path);
    if (refused) throw new Error(refused);
    let here: string;
    try {
      const r = await get(path, { credentials: "same-origin", cache: "no-cache" });
      const page = /^text\/html\b/i.test(r.headers.get("Content-Type") ?? "");
      if (r.ok && !page) return await r.arrayBuffer();
      here = r.ok ? "a page, not the file" : `HTTP ${r.status}`;
    } catch (e) {
      here = e instanceof Error ? e.message : String(e);
    }
    try {
      return await direct(path, at);
    } catch (e) {
      throw new Error(`${e instanceof Error ? e.message : String(e)} (at the page's own address: ${here})`);
    }
  };
}

/** The number on the app's icon (`os_badge {count}`): every agent that is working or waits for the owner; 0 clears it. */
export const badgeCount = (working: number, needsInput: number): number => Math.max(0, Math.trunc(working) || 0) + Math.max(0, Math.trunc(needsInput) || 0);
