// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// One agent in the sidebar. Selected = amber border + plaid background, drifting while it works; unselected cards have no background pattern.
import { memo, useState } from "react";
import { cn, statusPillClass } from "@infantry/ui";
import type { Agent } from "@/mock/types";
import { AgentAvatar } from "./agent-avatar";
import { AgentMenu } from "./agent-menu";
import { ActivityAgo, useNow } from "./activity-ago";
import { useStaleRunningMinutes } from "./use-stale-running";
import { staleRunningMinutes } from "@/daemon/agents";
import { SubtaskProgress } from "@/components/board/subtask-progress";
import { ProgressLine, SelectedStripes, Tooltip, TooltipContent, TooltipTrigger } from "@infantry/ui";

const running = (since: number) => {
  const s = Math.max(0, Math.round((Date.now() - since) / 1000));
  return s < 60 ? `${s}s` : s < 3600 ? `${Math.floor(s / 60)}m${String(s % 60).padStart(2, "0")}s` : `${Math.floor(s / 3600)}h`;
};

/** `⟳ 2 background` while the agent CLI runs tasks of its own (also at rest); hovering lists each with its running time. */
function BackgroundTag({ tasks }: { tasks: NonNullable<Agent["backgroundTasks"]> }) {
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <span className="shrink-0 rounded-full border border-info/50 px-1.5 text-[10px] leading-4 text-info" data-testid="background-tag">
          ⟳ {tasks.length} background
        </span>
      </TooltipTrigger>
      <TooltipContent>
        <ul className="space-y-0.5 text-xs">
          {tasks.map((t) => (
            <li key={t.id}>
              {t.label} · {running(t.startedAt)}
            </li>
          ))}
        </ul>
      </TooltipContent>
    </Tooltip>
  );
}

/** PULSE-BORDER-1: the border pulses while a turn runs (not idle, not "idle · N background");
 *  a stale turn (CARD-STALE-1) adds its red ring on top, so both show as a red ring around a pulsing border. */
export function cardStateClasses(working: boolean, stale: boolean): string {
  return cn(working && "border-pulse", stale && "ring-1 ring-danger/50");
}

/** AGENT-ACTIVITY-1: the card's timer: the agent's newest activity, from this session or another of its sessions. */
export function cardActivity(agent: Pick<Agent, "activityAt" | "agentActivity">): { at: number; title: string } {
  const o = agent.agentActivity;
  if (!o) return { at: agent.activityAt, title: "Last activity" };
  const ticket = o.ticketId ? ` on ticket ${o.ticketId}${o.ticketTitle ? ` (${o.ticketTitle})` : ""}` : "";
  return { at: o.at, title: `Last activity of this agent: session ${o.sessionId}${ticket}` };
}

/** Memoised: a card re-renders only when its own session (or the selection) changed. */
export const AgentCard = memo(function AgentCard({ agent, selected, onSelect }: { agent: Agent; selected: boolean; onSelect: (id: string) => void }) {
  const working = agent.status === "working";
  const compact = agent.group === "quiet";
  const [menu, setMenu] = useState(false);
  // CARD-STALE-1: a Running turn with no new activity past the threshold turns the timer red (the timer's meaning is unchanged).
  const threshold = useStaleRunningMinutes();
  const now = useNow(working && threshold > 0);
  const stale = staleRunningMinutes(agent.status, agent.activityAt, now, threshold);
  const shown = cardActivity(agent);
  return (
    <div className="group/card relative" onContextMenu={(e) => (e.preventDefault(), setMenu(true))}>
    <button
      type="button"
      onClick={() => onSelect(agent.id)}
      aria-pressed={selected}
      className={cn(
        "group relative w-full min-w-0 max-w-full overflow-hidden rounded-lg border-2 bg-card p-3 text-left transition-colors hover:border-info/40",
        "focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:outline-none",
        selected ? "border-warn" : "border-info/25",
        compact && "border",
        cardStateClasses(working, stale !== null),
      )}
      data-stale={stale !== null || undefined}
      data-working={working || undefined}
    >
      {/* Only the selected card gets the plaid; it animates only while the agent is working. */}
      <SelectedStripes active={selected} animate={working} />
      <div className="relative flex min-w-0 items-start gap-3">
        <AgentAvatar agent={agent} size="lg" live={!compact} className="mt-3 shrink-0" />
        <div className="min-w-0 flex-1 space-y-1 overflow-hidden">
          <div className="flex min-w-0 items-baseline justify-between gap-2">
            <span className="min-w-0 truncate text-[15px] font-semibold">{agent.name}</span>
            <span
              className={cn("shrink-0 text-xs", stale !== null ? "font-medium text-danger" : "text-muted-foreground")}
              title={stale !== null ? `Running ${stale} min without a new turn` : shown.title}
              data-testid="card-timer"
            ><ActivityAgo at={stale !== null ? agent.activityAt : shown.at} />
          </span>
          </div>

          {agent.ticketId && (
            <div className="truncate font-mono text-[11px] text-info">
              {agent.ticketId} <span className="font-sans">{agent.ticketTitle}</span>
            </div>
          )}

          {agent.heldBy ? (
            <div className="truncate text-xs font-medium text-warn" title="Running in the other app: resume it there, or stop it there first">
              {agent.statusLine}
            </div>
          ) : (
            !compact && <div className="truncate text-xs text-muted-foreground">{agent.statusLine}</div>
          )}
          {agent.progress !== undefined && !compact && <ProgressLine value={agent.progress} className="my-1.5" />}

          {agent.ticketRef && <SubtaskProgress ticketId={agent.ticketRef} short className="my-1" />}

          <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5 overflow-hidden text-xs">
            <span className={cn("shrink-0 font-medium", agent.roleId === "pm" ? "text-warn" : "text-info")}>{agent.roleId}</span>
            <span className={cn("shrink-0 rounded-full border px-1.5 text-[10px] leading-4", statusPillClass(agent.status))}>{agent.status}</span>
            {agent.backgroundTasks && <BackgroundTag tasks={agent.backgroundTasks} />}
            <span className="min-w-0 max-w-full truncate font-mono text-[10px] text-muted-foreground">{agent.sessionId}</span>
            {agent.projectName && <span className="min-w-0 max-w-full truncate text-foreground/80">{agent.projectName}</span>}
            <span className="min-w-0 max-w-full truncate text-muted-foreground">{agent.lastLine}</span>
          </div>

          {agent.ticketTitle && (
            <div className="truncate pt-1 text-xs">
              <span className="text-muted-foreground">on: </span>
              {agent.ticketTitle}
            </div>
          )}
        </div>
      </div>
    </button>
    <AgentMenu sessionId={agent.id} open={menu} onOpenChange={setMenu} />
    </div>
  );
});
