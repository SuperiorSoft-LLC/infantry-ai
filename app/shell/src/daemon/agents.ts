// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// Daemon sessions -> the sidebar/header view model (`Agent`). One Agent per session view, cached by view identity, so
// a card whose session did not change in a flush keeps the same object and does not re-render.
import { useMemo } from "react";
import { useShallow } from "zustand/react/shallow";
import { ago } from "@infantry/ui";
import { holdOf, inProject, withoutProject, isRunning, withoutAssistant, type AgentLastActivity, type AgentProfile, type ProjectSummary, type SessionView, type TicketSummary } from "@infantry/client";
import type { Agent, AgentStatus } from "@/mock/types";
import { useDaemon } from "./daemon";
import { useProjects } from "@/components/git/use-projects";
import { useBoard } from "@/components/board/use-board";

/**
 * [ticketStatus]: the board lane of the session's ticket; a quiet session whose ticket is Pending is ready to check.
 * NEEDS-INPUT-1: `needs-input` is an agent that needs an ANSWER (WAITING_INPUT: a question or approval card is open).
 * `waiting` is the flag a worker sets with `infantry waiting on` while a build or process runs: calm, no attention.
 */
function statusOf(v: SessionView, ticketStatus?: string): AgentStatus {
  const s = v.record.state;
  const hold = holdOf(v.record);
  if (hold) return hold;
  if (isRunning(v.record)) return "working";
  if (ticketStatus === "pending") return "review";
  if (s === "FAILED" || s === "ORPHANED") return "error";
  if (s === "EXITED") return "done";
  return "idle";
}

/** The status line while the agent compacts its context (Kotlin `COMPACTING_LABEL`). */
export const COMPACTING_LABEL = "Compacting…";

function statusLine(v: SessionView): string {
  const r = v.record;
  if (r.heldBy) return `live in ${r.heldBy}`;
  if (r.state === "WAITING_INPUT") return "needs input";
  if (r.watchLabel) return r.watchLabel;
  if (r.waiting?.reason) return `waiting: ${r.waiting.reason}`;
  // PARITY-AUDIT-1 #18 (Kotlin COMPACTING_LABEL): shown on the card, the header and the chat spinner until it clears.
  if (v.compacting) return COMPACTING_LABEL;
  const st = v.status;
  if (isRunning(r) && st?.tool) return st.activity ? `${st.tool}: ${st.activity}` : st.tool;
  if (isRunning(r) && st?.runActivity?.label) return st.runActivity.label;
  if (r.progress?.label) return r.progress.label;
  if (r.lastError && r.state === "FAILED") return r.lastError;
  if (isRunning(r)) return st?.runActivity?.state ?? "working";
  // STUCK-RUNNING-1: at rest with tasks of the CLI's own still going reads idle, never Running.
  const bg = r.backgroundTasks?.length ?? 0;
  return bg && r.state === "IDLE" ? `idle · ${bg} background` : r.state.toLowerCase().replace(/_/g, " ");
}

export function compact(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return String(n);
}

/** A stable hue per session, so an avatar keeps its colour across restarts of the UI. */
function hueOf(id: string): number {
  let h = 0;
  for (let i = 0; i < id.length; i++) h = (h * 31 + id.charCodeAt(i)) >>> 0;
  return h % 360;
}

function title(s: string): string {
  return s ? s.charAt(0).toUpperCase() + s.slice(1) : s;
}

/** TEXT-MISC-1: the one display name of a session (display name, agent name, role, then "Session"). */
export function agentName(r: SessionView["record"], profiles: Record<string, AgentProfile> = {}): string {
  const profile = r.agentId ? profiles[r.agentId] : undefined;
  return r.displayName?.trim() || profile?.name || (r.role ? title(r.role) : "Session");
}

/** TEXT-MISC-1: the one short session id (the sidebar's), so a session reads the same everywhere. */
export function shortSessionId(id: string): string {
  return id.slice(0, 8);
}

/** TEXT-MISC-1: "Name · 1a2b3c4d", the label a list or picker shows for a session (same as `useAgent(id)`). */
export function sessionLabel(r: SessionView["record"], profiles: Record<string, AgentProfile> = {}): string {
  return `${agentName(r, profiles)} · ${shortSessionId(r.id)}`;
}

/**
 * The time a session view was last active: the one rule for the card's timer and for an agent's latest activity.
 * INFANTRY-UPDATE-0822: the session's own record is the truth: its latest turn start (`lastTurnAt`) or turn output /
 * end (`lastOutputAt`), the same pair the daemon keeps as the agent's activity. The window's live stamp
 * (`activityAt`, set when a live frame arrives) only moves it later, never back: a window that missed live frames
 * (a reconnect, frames dropped or replayed) took a newer record from the session list yet showed "17h ago".
 */
function viewActivityAt(v: SessionView): number {
  const r = v.record;
  const turn = Math.max(Number(r.lastTurnAt ?? 0), Number(r.lastOutputAt ?? 0));
  const live = v.activityAt ?? r.lastEventAt ?? r.lastHeartbeat;
  return turn > 0 ? Math.max(turn, live ?? 0) : live;
}

/**
 * AGENT-ACTIVITY-1: each saved agent's newest activity across ALL its sessions: the sessions this window holds, and the
 * daemon's kept `lastActivity` (it outlives a ticket worker session removed after its ticket). Keyed by agent id.
 */
export function agentLatest(views: SessionView[], profiles: Record<string, AgentProfile>): Record<string, AgentLastActivity> {
  const out: Record<string, AgentLastActivity> = {};
  const offer = (agentId: string, a: AgentLastActivity) => {
    const cur = out[agentId];
    if (!cur || a.at > cur.at) out[agentId] = a;
  };
  for (const [id, p] of Object.entries(profiles)) if (p.lastActivity) offer(id, p.lastActivity);
  for (const v of views) {
    const id = v.record.agentId;
    if (id && profiles[id]) offer(id, { at: viewActivityAt(v), sessionId: v.record.id, ticketId: v.record.ticketId ?? null });
  }
  return out;
}

export function toAgent(
  v: SessionView,
  profiles: Record<string, AgentProfile>,
  tickets: Record<string, TicketSummary>,
  projects: ProjectSummary[] = [],
  latest?: AgentLastActivity,
): Agent {
  const r = v.record;
  const activityAt = viewActivityAt(v);
  // AGENT-ACTIVITY-1: the agent worked later in another of its sessions (one since removed, too): the card shows that.
  const other = latest && latest.sessionId !== r.id && latest.at > activityAt ? latest : undefined;
  let tin = 0, tout = 0;
  for (const u of Object.values(v.usage)) {
    tin += u.input;
    tout += u.output;
  }
  const status = statusOf(v, r.ticketId ? tickets[r.ticketId]?.status : undefined);
  return {
    id: r.id,
    name: agentName(r, profiles),
    roleId: r.role ?? "assistant",
    sessionId: shortSessionId(r.id),
    status,
    statusLine: statusLine(v),
    ticketId: r.ticketId ? r.ticketId.replace(/^ticket-/, "").slice(0, 8) : undefined,
    ticketRef: r.ticketId ?? undefined,
    ticketTitle: r.ticketId ? tickets[r.ticketId]?.title : undefined,
    progress: r.progress && isRunning(r) ? (r.progress.percent ?? null) : undefined,
    age: ago(r.lastHeartbeat),
    activityAt,
    agentActivity: other
      ? {
          at: other.at,
          sessionId: shortSessionId(other.sessionId),
          ticketId: other.ticketId ? other.ticketId.replace(/^ticket-/, "").slice(0, 8) : undefined,
          ticketTitle: other.ticketId ? tickets[other.ticketId]?.title : undefined,
        }
      : undefined,
    lastLine: v.lastLine || r.lastAction || r.workingDir,
    group: status === "working" || status === "waiting" || status === "needs-input" ? "running" : "quiet",
    provider: r.provider,
    model: r.model ?? "default",
    runs: r.runCount ?? 0,
    tokensIn: `${compact(tin)} in`,
    tokensOut: `${compact(tout)} out`,
    tokensKnown: Object.keys(v.usage).length > 0,
    hue: hueOf(r.id),
    projectId: r.projectId ?? undefined,
    projectName: r.projectId ? (projects.find((p) => p.id === r.projectId)?.name ?? r.projectId) : undefined,
    heldBy: r.heldBy ?? undefined,
    backgroundTasks: r.backgroundTasks?.length ? r.backgroundTasks.map((t) => ({ id: t.id, label: t.label, startedAt: Number(t.startedAt) })) : undefined,
  };
}

const cache = new WeakMap<SessionView, { profiles: unknown; tickets: unknown; projects: unknown; latest?: AgentLastActivity; agent: Agent }>();

const sameLatest = (a?: AgentLastActivity, b?: AgentLastActivity) => a?.at === b?.at && a?.sessionId === b?.sessionId;

function cachedAgent(
  v: SessionView,
  profiles: Record<string, AgentProfile>,
  tickets: Record<string, TicketSummary>,
  projects: ProjectSummary[],
  latest: Record<string, AgentLastActivity> = {},
): Agent {
  const mine = v.record.agentId ? latest[v.record.agentId] : undefined;
  const hit = cache.get(v);
  if (hit && hit.profiles === profiles && hit.tickets === tickets && hit.projects === projects && sameLatest(hit.latest, mine)) return hit.agent;
  const agent = toAgent(v, profiles, tickets, projects, mine);
  cache.set(v, { profiles, tickets, projects, latest: mine, agent });
  return agent;
}

/**
 * CACHE-ONE-1: the board store owns tickets. It replaces its map on every `tickets` and drops a deleted ticket, so an
 * agent whose ticket is gone loses its "review" (the daemon store only merges). Until the board has loaded, the
 * daemon store's copy stands in.
 */
export function ticketSource(board: { loaded: boolean; tickets: Record<string, TicketSummary> }, daemon: Record<string, TicketSummary>): Record<string, TicketSummary> {
  return board.loaded ? board.tickets : daemon;
}

function useTicketSource(): Record<string, TicketSummary> {
  const board = useBoard(useShallow((s) => ({ loaded: s.loaded, tickets: s.tickets })));
  const daemon = useDaemon((s) => s.tickets);
  return ticketSource(board, daemon);
}

/** FIRST-SYNC-1: true until the project list has arrived and a project is selected. Lists of sessions stay empty
 *  ("Syncing") meanwhile, so no session shows under a wrong or default project and nothing jumps when projects load. */
export function useSyncing(): boolean {
  // POPOUT-PROJECTS-1: the projects store is the one list (it loads itself on link open in every window).
  return useProjects((s) => !s.loaded || (s.projects.length > 0 && !s.currentId));
}

/** The daemon's host as the user typed it (for "Syncing with <host>…"). */
export function useDaemonHost(): string {
  const url = useDaemon((s) => s.connection.url);
  try { return new URL(url).hostname; } catch { return "the daemon"; }
}

/** Every session of the selected project as an Agent, newest first. The Assistant is not one of them: it lives in its own box. */
export function useAgentList(): Agent[] {
  const syncing = useSyncing();
  const { sessions, agents } = useDaemon(
    useShallow((s) => ({ sessions: s.sessions, agents: s.agents })),
  );
  const tickets = useTicketSource();
  const projects = useProjects((s) => s.projects);
  const projectId = useProjects((s) => s.currentId);
  return useMemo(() => {
    if (syncing) return [];
    const latest = agentLatest(Object.values(sessions), agents);
    return inProject(withoutAssistant(Object.values(sessions)), projectId)
      .sort((a, b) => b.record.spawnedAt - a.record.spawnedAt)
      .map((v) => cachedAgent(v, agents, tickets, projects, latest));
  }, [sessions, agents, tickets, projects, projectId, syncing]);
}

/** Sessions that belong to no project, newest first: the sidebar's "No project" group (empty with no project open). */
export function useUnassignedAgentList(): Agent[] {
  const syncing = useSyncing();
  const { sessions, agents } = useDaemon(
    useShallow((s) => ({ sessions: s.sessions, agents: s.agents })),
  );
  const tickets = useTicketSource();
  const projects = useProjects((s) => s.projects);
  const projectId = useProjects((s) => s.currentId);
  return useMemo(() => {
    if (syncing || !projectId) return [];
    const latest = agentLatest(Object.values(sessions), agents);
    return withoutProject(withoutAssistant(Object.values(sessions)))
      .sort((a, b) => b.record.spawnedAt - a.record.spawnedAt)
      .map((v) => cachedAgent(v, agents, tickets, projects, latest));
  }, [sessions, agents, tickets, projects, projectId, syncing]);
}

/** One session as an Agent (null when it is gone). */
export function useAgent(id: string): Agent | null {
  const { view, agents } = useDaemon(
    useShallow((s) => ({ view: s.sessions[id], agents: s.agents })),
  );
  // AGENT-ACTIVITY-1: the same latest-activity rule as the lists; picked as plain fields so other sessions' flushes
  // re-render this one only when its agent's latest activity moved.
  const latestAt = useDaemon((s) => latestField(s.sessions, s.agents, id, "at"));
  const latestSid = useDaemon((s) => latestField(s.sessions, s.agents, id, "sessionId"));
  const latestTicket = useDaemon((s) => latestField(s.sessions, s.agents, id, "ticketId"));
  const tickets = useTicketSource();
  const projects = useProjects((s) => s.projects);
  if (!view) return null;
  const agentId = view.record.agentId;
  const latest = agentId && latestAt !== undefined ? { [agentId]: { at: latestAt as number, sessionId: latestSid as string, ticketId: latestTicket as string | null } } : {};
  return cachedAgent(view, agents, tickets, projects, latest);
}

function latestField(sessions: Record<string, SessionView>, agents: Record<string, AgentProfile>, id: string, k: keyof AgentLastActivity) {
  const agentId = sessions[id]?.record.agentId;
  if (!agentId || !agents[agentId]) return undefined;
  const mine = Object.values(sessions).filter((v) => v.record.agentId === agentId);
  return agentLatest(mine, { [agentId]: agents[agentId] })[agentId]?.[k];
}

/** Every session of every project as an Agent, newest first (the Global Workers board). */
export function useAllAgentList(): Agent[] {
  const { sessions, agents } = useDaemon(
    useShallow((s) => ({ sessions: s.sessions, agents: s.agents })),
  );
  const tickets = useTicketSource();
  const projects = useProjects((s) => s.projects);
  return useMemo(() => {
    const latest = agentLatest(Object.values(sessions), agents);
    return Object.values(sessions).sort((a, b) => b.record.spawnedAt - a.record.spawnedAt).map((v) => cachedAgent(v, agents, tickets, projects, latest));
  }, [sessions, agents, tickets, projects]);
}

/** STATUS-ONE-1: the one "working" rule for every count (header counter, sidebar, Global Workers, board). */
export function isWorking(a: Pick<Agent, "status">): boolean {
  return a.status === "working";
}
export function workingCount(agents: Pick<Agent, "status">[]): number {
  return agents.reduce((n, a) => n + (isWorking(a) ? 1 : 0), 0);
}

/** CARD-STALE-1: the setting key (minutes) and its default; 0 turns the red timer off. */
export const STALE_RUNNING_KEY = "limits.ui.staleRunningMinutes";
export const STALE_RUNNING_DEFAULT = 30;

/** Minutes a Running session has gone without new activity, when that is past [minutes]; otherwise null.
 *  Only `working` (a turn actually running) counts: idle with background tasks, waiting or finished never do. */
export function staleRunningMinutes(status: Agent["status"], activityAt: number, now: number, minutes: number): number | null {
  if (status !== "working" || !(minutes > 0)) return null;
  const gone = Math.floor((now - activityAt) / 60_000);
  return gone >= minutes ? gone : null;
}
