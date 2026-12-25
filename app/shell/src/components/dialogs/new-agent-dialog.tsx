// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// The New agent form (NewAgentDialog.kt): 1. a searchable grid of role cards, 2. harness, provider and model seeded
// from the role's binding, 3. the first task. The dialog host owns the draft so its Add button can act on it.
import { useEffect, useMemo, useState } from "react";
import { Check, SearchX } from "lucide-react";
import { useStore } from "zustand";
import {
  EMPTY_DRAFT,
  addBlockedReason,
  createLauncherStore,
  rankRoles,
  roleList,
  withDefaults,
  withRole,
  isLocalRunner,
  parseContextLimit,
  formatContextLimit,
  runnerRequest,
  type HarnessInfo,
  type LauncherStore,
  type NewAgentDraft,
} from "@infantry/client";
import { EmptyState, Input, Textarea, cn } from "@infantry/ui";
import { daemonStore, useDaemon } from "@/daemon/daemon";
import { runnerStores } from "@/daemon/runner-stores";
import { ExecutorPicker, RunnerPicker } from "./executor-picker";
import { ContextLimitField } from "./context-limit-field";
import { ModePicker } from "./mode-picker";
import { projectsStore } from "@/components/git/use-projects";
import { RoleAvatar } from "@/components/agents/agent-avatar";
import { RoleGlyph } from "@/components/agents/role-icon";
import { useRoles, useRolesLoaded } from "@/components/knowledge/use-knowledge";

export { EMPTY_DRAFT, addBlockedReason };
export type { NewAgentDraft };

let launcher: LauncherStore | null = null;
export function launcherStore(): LauncherStore {
  return (launcher ??= createLauncherStore(daemonStore().getState()));
}

/** Loads the harness and model lists once the link is open. */
export function useLauncher() {
  const open = useDaemon((s) => s.connection.state) === "open";
  useEffect(() => {
    if (open) launcherStore().getState().ensureLoaded();
  }, [open]);
  return useStore(launcherStore(), (s) => s);
}

/**
 * RR-14: the harnesses and model groups to pick from. With no runner, `local` or `any` they are this machine's (the launcher's own);
 * with a paired runner picked they are THAT runner's `providers` and `models`, read through `runner_frame`, so only what is installed there shows.
 */
export function useExecutorLists(runner: string | null | undefined) {
  const here = useLauncher();
  const remote = !isLocalRunner(runner) && runner !== "any";
  const st = runnerStores(remote ? runner : "local");
  const open = useDaemon((s) => s.connection.state) === "open";
  useEffect(() => {
    if (!remote || !open) return;
    st.providers.getState().refresh();
    st.catalog.getState().refresh();
  }, [remote, open, st]);
  const providers = useStore(st.providers, (s) => s.data);
  const loaded = useStore(st.providers, (s) => s.loaded);
  const refusal = useStore(st.providers, (s) => s.refusal);
  const catalog = useStore(st.catalog, (s) => s.data);
  // RR-VIS: an old runner refuses `providers`: fall back to the harnesses its hello named, so the list is never stuck.
  const [hello, setHello] = useState<HarnessInfo[]>([]);
  useEffect(() => {
    if (!remote || !refusal || !open) return;
    runnerRequest(daemonStore().getState(), null, "runner_admin", JSON.stringify({ op: "detail", name: runner }), 8000).then(
      (e) => setHello(((JSON.parse(e.data).helloHarnesses ?? []) as { id: string; loggedIn: boolean }[]).map((h) => ({ id: h.id, available: h.loggedIn, models: [] }) as unknown as HarnessInfo)),
      () => setHello([]),
    );
  }, [remote, refusal, open, runner]);
  if (!remote) return { harnesses: here.harnesses, catalog: here.catalog, runners: here.runners, remote, loaded: here.loaded, refusal: null as string | null };
  return { harnesses: providers.length === 0 && refusal ? hello : providers, catalog, runners: here.runners, remote, loaded, refusal };
}

/** The effective default limit as the daemon resolves it (role > project > app > default): "default 500k". */
function useContextDefault(project: string | null, role: string | null): string {
  const open = useDaemon((s) => s.connection.state) === "open";
  const [hint, setHint] = useState("default");
  useEffect(() => {
    if (!open) return;
    let live = true;
    runnerRequest(daemonStore().getState(), null, "session_context_limit", JSON.stringify({ default: true, project, role }), 8000).then(
      (e) => live && setHint(`default ${formatContextLimit((JSON.parse(e.data) as { contextLimit?: number }).contextLimit)}`.trim()),
      () => live && setHint("default"),
    );
    return () => {
      live = false;
    };
  }, [open, project, role]);
  return hint;
}

function Step({ n, title, missing, children }: { n: number; title: string; missing?: boolean; children: React.ReactNode }) {
  return (
    <section className="space-y-2" aria-label={title}>
      <h3 className="flex items-center gap-2 text-[13px] font-semibold">
        {n}. {title}
        {missing && <span className="text-[11px] font-normal text-danger">* required</span>}
      </h3>
      {children}
    </section>
  );
}

export function NewAgentBody({ draft, onChange, onSubmit }: { draft: NewAgentDraft; onChange: (d: NewAgentDraft) => void; onSubmit: () => void }) {
  useRolesLoaded();
  const { harnesses, catalog, runners, remote, loaded: listsLoaded, refusal } = useExecutorLists(draft.runner);
  const rolesById = useRoles((s) => s.roles);
  const bindings = useRoles((s) => s.bindings);
  const loaded = useRoles((s) => s.loaded);
  const [query, setQuery] = useState("");
  const defaultHint = useContextDefault(null, draft.roleId);
  const all = useMemo(() => roleList(rolesById).filter((r) => !r.disabled), [rolesById]);
  const options = useMemo(() => rankRoles(all, query), [all, query]);

  // Catalogs that arrive after a role was picked seed the executor then, without losing the draft.
  useEffect(() => {
    if (!draft.harness && harnesses.length > 0) {
      onChange(draft.roleId ? withRole(draft, draft.roleId, bindings[draft.roleId], harnesses, catalog) : withDefaults(draft, harnesses, catalog));
    }
  }, [harnesses, catalog]); // eslint-disable-line react-hooks/exhaustive-deps

  return (
    <div className="space-y-5">
      <Step n={1} title="Role (optional)">
        <Input
          placeholder="Search roles..."
          aria-label="Search roles"
          autoFocus
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
        {!loaded && all.length === 0 ? (
          <p className="text-xs text-muted-foreground">Loading roles from the daemon...</p>
        ) : options.length === 0 ? (
          <EmptyState icon={<SearchX className="size-5" />} title="No role matches" hint={query ? `Nothing named "${query}".` : "The daemon has no roles yet."} />
        ) : (
          <div role="listbox" aria-label="Roles" className="grid max-h-48 grid-cols-2 gap-1.5 overflow-y-auto pr-1">
            {options.map((r) => {
              const picked = r.id === draft.roleId;
              return (
                <button
                  key={r.id}
                  type="button"
                  role="option"
                  aria-selected={picked}
                  onClick={() => onChange(withRole(draft, r.id, bindings[r.id], harnesses, catalog))}
                  className={cn(
                    "flex min-w-0 items-center gap-2 rounded-lg border bg-card p-1.5 text-left transition-colors focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:outline-none",
                    picked ? "border-warn" : "border-info/25 hover:border-info/50",
                  )}
                >
                  <RoleAvatar roleId={r.id} size="md" />
                  <span className="min-w-0 flex-1">
                    <span className="flex items-center gap-1 text-[13px] font-medium">
                      <RoleGlyph icon={r.icon} className="size-3 shrink-0 text-muted-foreground" />
                      <span className="truncate">{r.name}</span>
                    </span>
                    <span className="block truncate font-mono text-[10px] text-muted-foreground">{r.id}</span>
                  </span>
                  {picked && <Check className="size-4 shrink-0 text-warn" aria-hidden />}
                </button>
              );
            })}
          </div>
        )}
      </Step>

      {(
        <Step n={2} title="Harness, provider and model" missing={!draft.harness}>
          <ExecutorPicker
            idPrefix="new-agent"
            value={{ harness: draft.harness, group: draft.group, model: draft.model, effort: draft.effort ?? null }}
            harnesses={harnesses}
            catalog={catalog}
            emptyText={remote && refusal ? "Could not read this runner's tools" : remote && listsLoaded ? "Nothing installed on this runner" : undefined}
            onChange={(v) => onChange({ ...draft, ...v })}
          />
          {remote && refusal && (
            <p role="alert" className="text-xs text-danger">
              Could not read the tools on runner {draft.runner}: {refusal}. The runner may be too old to answer: Settings &gt; Runners &gt; Update runner.
            </p>
          )}
          {remote && !refusal && listsLoaded && harnesses.length === 0 && (
            <p className="text-xs text-muted-foreground">Nothing is installed on runner {draft.runner} yet. Settings &gt; Runners &gt; Set up this runner.</p>
          )}
        </Step>
      )}

      {runners.length > 0 && (
        <Step n={3} title="Runner (optional)">
          <RunnerPicker idPrefix="new-agent" value={draft.runner ?? null} runners={runners} onChange={(runner) => onChange(draft.runner === runner ? draft : { ...draft, runner, harness: null, group: null, model: null, effort: null })} />
        </Step>
      )}

      <Step n={runners.length > 0 ? 4 : 3} title="Max context (optional)">
        <ContextLimitField idPrefix="new-agent" value={draft.contextLimit ?? ""} onChange={(contextLimit) => onChange({ ...draft, contextLimit })} hint={defaultHint} />
      </Step>

      <Step n={runners.length > 0 ? 5 : 4} title="Mode">
        <ModePicker idPrefix="new-agent" value={draft.mode ?? "normal"} onChange={(mode) => onChange({ ...draft, mode })} />
      </Step>

      <Step n={runners.length > 0 ? 6 : 5} title="First task" missing={!draft.task.trim()}>
        <Textarea
          aria-label="First task"
          placeholder="What should this agent do first?"
          rows={3}
          value={draft.task}
          onChange={(e) => onChange({ ...draft, task: e.target.value })}
          onKeyDown={(e) => {
            if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) onSubmit();
          }}
        />
      </Step>
    </div>
  );
}


/** Add: the existing spawn with the picked role, harness and model, then the first task. */
export function addAgent(d: NewAgentDraft): void {
  const store = daemonStore().getState();
  const opts: Record<string, unknown> = {};
  if (d.roleId) opts.role = d.roleId;
  if (d.harness) opts.provider = d.harness;
  if (d.model) opts.model = d.model;
  if (d.effort) opts.effort = d.effort;
  if (d.runner) opts.runner = d.runner;
  const limit = parseContextLimit(d.contextLimit);
  if (limit != null) opts.contextLimit = limit;
  if (d.mode === "plan") opts.mode = "plan";
  const open = projectsStore().getState().currentId;
  if (open) opts.projectId = open;
  if (store.spawnWith(opts)) store.sendFrame({ type: "prompt", data: d.task.trim() });
}
