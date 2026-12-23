// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// The OS request queue (OS-ASK-QUEUE-2): titled forms an asker composed (`request_list` -> `requests`, the `request`
// push), joined with open owner questions and pending tool approvals, which the daemon lists in the same queue and
// answers through the same `request_answer` frame. This store never keeps a typed value: the window holds it while
// it is typed and sends it once.
import { createStore, type StoreApi } from "zustand/vanilla";
import { json, type Envelope } from "../wire";

export interface RequestOption {
  label: string;
  description?: string;
}

/** One input the asker composed. `kind` is an open string: an unknown kind is drawn as a plain text box. */
export interface RequestField {
  name: string;
  label: string;
  kind: string;
  help?: string;
  required?: boolean;
  options?: RequestOption[];
  multi?: boolean;
  multiline?: boolean;
}

export interface OsRequest {
  id: string;
  source: string;
  sessionId: string;
  agentId?: string | null;
  role?: string | null;
  projectId?: string | null;
  title: string;
  body: string;
  fields: RequestField[];
  state: string;
  createdAt: number;
}

export type RequestValue = string | string[];

export interface RequestsLink {
  sendFrame(env: Envelope): boolean;
  onFrame(listener: (env: Envelope) => void): () => void;
}

export interface RequestsState {
  requests: Record<string, OsRequest>;
  loaded: boolean;
  refusal: string | null;
}

export interface RequestsActions {
  ensureLoaded(): void;
  answer(requestId: string, values: Record<string, RequestValue>): boolean;
  cancel(requestId: string): boolean;
  clearRefusal(): void;
  dispose(): void;
}

export type RequestsStore = StoreApi<RequestsState & RequestsActions>;

/** Open requests, oldest first: the order the window stacks them. */
export function openRequests(r: Record<string, OsRequest>): OsRequest[] {
  return Object.values(r)
    .filter((x) => x.state === "open")
    .sort((a, b) => a.createdAt - b.createdAt || a.id.localeCompare(b.id));
}

/** A request is ready to send when every required field has a value. */
export function missingFields(req: OsRequest, values: Record<string, RequestValue>): RequestField[] {
  return req.fields.filter((f) => {
    if (f.required === false) return false;
    const v = values[f.name];
    return v == null || (Array.isArray(v) ? v.length === 0 : v.trim() === "");
  });
}

export function createRequestsStore(link: RequestsLink): RequestsStore {
  return createStore<RequestsState & RequestsActions>()((set, get) => {
    let counter = 0;
    const frame = (type: string, data: string): boolean => {
      counter += 1;
      return link.sendFrame({ type, data, requestId: `req:${counter.toString(36)}` });
    };
    const refetch = () => void frame("request_list", "");
    const off = link.onFrame((env) => {
      switch (env.type) {
        case "requests": {
          const list = json<OsRequest[]>(env.data);
          if (Array.isArray(list)) set({ requests: Object.fromEntries(list.map((r) => [r.id, r])), loaded: true });
          return;
        }
        case "request": {
          const r = json<OsRequest>(env.data);
          if (!r?.id) return;
          const rest = { ...get().requests };
          if (r.state === "open") rest[r.id] = r;
          else delete rest[r.id];
          set({ requests: rest });
          return;
        }
        // The joined sources change in their own stores; ask the daemon for the merged queue again.
        case "question":
        case "prompt_request":
        case "prompt_resolved":
          if (get().loaded) refetch();
          return;
        case "error":
          if (env.requestId?.startsWith("req:")) set({ refusal: env.data });
          return;
      }
    });
    return {
      requests: {},
      loaded: false,
      refusal: null,
      ensureLoaded: () => {
        if (!get().loaded) refetch();
      },
      answer: (requestId, values) => {
        const ok = frame("request_answer", JSON.stringify({ requestId, values }));
        if (!ok) set({ refusal: "answer not sent: the daemon link is down" });
        return ok;
      },
      cancel: (requestId) => frame("request_cancel", JSON.stringify({ requestId })),
      clearRefusal: () => set({ refusal: null }),
      dispose: off,
    };
  });
}
