// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// Session actions (RUST-SESS-2): interrupt (the store's existing `interrupt`), restart (`session_restart`; a mid-turn
// refusal offers a forced retry), switch provider/model (`session_swap`, providers from the launcher's harness list)
// and its mode (PLAN-MODE-1: `session_mode`, Normal | Plan), and remove. Session stats live in the one Stats modal (top-right button). The composer toolbar opens these dialogs; every dialog is
// the one modal.
import { useEffect, useState } from "react";
import { createStore } from "zustand/vanilla";
import { useStore } from "zustand";
import { chatKey, createSessionActions, dropChatDraft, formatContextLimit, isMidTurnRefusal, parseContextLimit, type SessionActions, type SessionMode } from "@infantry/client";
import { AppDialog, Button, Input, ConfirmDialog, RefusalBanner } from "@infantry/ui";
import { daemonStore, useDaemon } from "@/daemon/daemon";
import { useAgent } from "@/daemon/agents";
import { useLauncher } from "@/components/dialogs/new-agent-dialog";
import { ContextLimitField } from "@/components/dialogs/context-limit-field";
import { ExecutorPicker, type ExecutorValue } from "@/components/dialogs/executor-picker";
import { ModePicker } from "@/components/dialogs/mode-picker";

type Modal = "restart" | "swap" | "limit" | "delete" | "wall";

const modal = createStore<{ open: Modal | null; sessionId: string | null }>(() => ({ open: null, sessionId: null }));

/** Opens one of the session dialogs for [sessionId] (the composer toolbar uses this too). */
export function openSessionDialog(kind: Modal, sessionId: string): void {
  modal.setState({ open: kind, sessionId });
}

let actions: SessionActions | null = null;
export function sessionActions(): SessionActions {
  return (actions ??= createSessionActions(daemonStore().getState()));
}

/** Rendered once in the session view: whichever session dialog is open. */
export function SessionDialogs() {
  const { open, sessionId } = useStore(modal);
  const close = (): void => modal.setState({ open: null });
  if (!open || !sessionId) return null;
  if (open === "restart") return <RestartDialog sessionId={sessionId} onClose={close} />;
  if (open === "swap") return <SwapDialog sessionId={sessionId} onClose={close} />;
  if (open === "limit") return <ContextLimitDialog sessionId={sessionId} onClose={close} />;
  if (open === "wall") return <WallDialog sessionId={sessionId} onClose={close} />;
  return <DeleteDialog sessionId={sessionId} onClose={close} />;
}

function Refusal({ text }: { text: string | null }) {
  return <RefusalBanner className="mb-0" text={text} />;
}

/** Remove a session (`session_delete`): "This can't be undone", Cancel first. */
function DeleteDialog({ sessionId, onClose }: { sessionId: string; onClose: () => void }) {
  const name = useAgent(sessionId)?.name ?? null;
  const remove = (): void => {
    daemonStore().getState().sendFrame({ type: "session_delete", data: sessionId, sessionId });
    dropChatDraft(chatKey(sessionId)); // CHAT-DRAFT-1: a chat removed for good takes its unsent text with it
    onClose();
  };
  return (
    <ConfirmDialog
      open
      onCancel={onClose}
      onConfirm={remove}
      title={`Remove ${name ?? "this session"}?`}
      description="The session and its transcript are removed. This can't be undone."
      confirmLabel="Remove"
    >
      <p className="text-sm text-muted-foreground">A running turn is stopped first. Git branches and worktrees are not touched.</p>
    </ConfirmDialog>
  );
}

function RestartDialog({ sessionId, onClose }: { sessionId: string; onClose: () => void }) {
  const [busy, setBusy] = useState(false);
  const [why, setWhy] = useState<string | null>(null);
  const midTurn = !!why && isMidTurnRefusal(why);
  const go = (force: boolean): void => {
    setBusy(true);
    setWhy(null);
    sessionActions()
      .restart(sessionId, force)
      .then(onClose, (e) => setWhy(String(e)))
      .finally(() => setBusy(false));
  };
  return (
    <AppDialog
      open
      onOpenChange={(o) => !o && onClose()}
      title="Restart session"
      description="Stops the agent process and starts it again on the same conversation."
      footer={
        <div className="flex gap-2">
          <Button variant="ghost" size="sm" onClick={onClose}>
            Cancel
          </Button>
          {midTurn ? (
            <Button variant="destructive" size="sm" disabled={busy} onClick={() => go(true)}>
              Restart anyway
            </Button>
          ) : (
            <Button size="sm" disabled={busy} onClick={() => go(false)}>
              Restart
            </Button>
          )}
        </div>
      }
    >
      <div className="space-y-2 text-[13px]">
        <p>
          Restart <span className="font-mono text-xs">{sessionId.slice(0, 8)}</span>?
        </p>
        <Refusal text={why} />
        {midTurn && <p className="text-xs text-muted-foreground">The session is mid-turn. Restarting anyway ends the running turn.</p>}
      </div>
    </AppDialog>
  );
}

/** Modify session: show the effective max context and its source, change it, and say when it takes effect. */
function ContextLimitDialog({ sessionId, onClose }: { sessionId: string; onClose: () => void }) {
  const record = useDaemon((s) => s.sessions[sessionId]?.record);
  const [text, setText] = useState(formatContextLimit(record?.contextLimit));
  const [busy, setBusy] = useState(false);
  const [why, setWhy] = useState<string | null>(null);
  const [effect, setEffect] = useState<string | null>(null);
  const parsed = parseContextLimit(text);
  const bad = text.trim() !== "" && parsed == null;
  const now = record?.contextLimit == null ? "not set" : formatContextLimit(record.contextLimit);
  const submit = (): void => {
    setBusy(true);
    setWhy(null);
    sessionActions()
      .setContextLimit(sessionId, parsed)
      .then((r) => setEffect(r.effect), (e) => setWhy(String(e)))
      .finally(() => setBusy(false));
  };
  return (
    <AppDialog
      open
      onOpenChange={(o) => !o && onClose()}
      title="Max context"
      description={record ? `Now: ${now}${record.contextLimitSource ? ` (${record.contextLimitSource})` : ""} \u00b7 ${record.contextLimitSupport ?? "unknown support"}` : undefined}
      footer={
        <div className="flex gap-2">
          <Button variant="ghost" size="sm" onClick={onClose}>
            {effect ? "Close" : "Cancel"}
          </Button>
          <Button size="sm" disabled={busy || bad} onClick={submit}>
            Apply
          </Button>
        </div>
      }
    >
      <div className="space-y-3">
        <ContextLimitField
          idPrefix="modify"
          value={text}
          onChange={(v) => {
            setText(v);
            setEffect(null);
          }}
          hint="blank = the settings default"
        />
        {record?.contextLimitHow && <p className="text-xs text-muted-foreground">{record.contextLimitHow}</p>}
        {effect && (
          <p role="status" className="text-xs">
            {effect}
          </p>
        )}
        <Refusal text={why} />
      </div>
    </AppDialog>
  );
}

/** WALL-OFF-1: the OS wall for ONE chat. Off unless turned on here; the log says what was walled, what was blocked and why a chat shows nothing. */
function WallDialog({ sessionId, onClose }: { sessionId: string; onClose: () => void }) {
  const [state, setState] = useState<{ on: boolean; logPath: string; log: string[] } | null>(null);
  const [busy, setBusy] = useState(false);
  const [why, setWhy] = useState<string | null>(null);
  const [changed, setChanged] = useState(false);
  useEffect(() => {
    sessionActions().wall(sessionId).then(setState, (e) => setWhy(String(e)));
  }, [sessionId]);
  const flip = (on: boolean): void => {
    setBusy(true);
    setWhy(null);
    sessionActions()
      .setWall(sessionId, on)
      .then((s) => (setState(s), setChanged(true)), (e) => setWhy(String(e)))
      .finally(() => setBusy(false));
  };
  const restart = (): void => {
    setBusy(true);
    sessionActions()
      .restart(sessionId, false)
      .then(onClose, (e) => setWhy(String(e)))
      .finally(() => setBusy(false));
  };
  return (
    <AppDialog
      open
      onOpenChange={(o) => !o && onClose()}
      title="Wall for this chat"
      description="Off by default. On, Windows itself refuses every write outside the allowed folders, for this chat only."
      footer={
        <div className="flex gap-2">
          <Button variant="ghost" size="sm" onClick={onClose}>
            Close
          </Button>
          {changed && (
            <Button size="sm" disabled={busy} onClick={restart}>
              Restart this chat now
            </Button>
          )}
          {state && (
            <Button size="sm" variant={state.on ? "destructive" : "default"} disabled={busy} onClick={() => flip(!state.on)}>
              {state.on ? "Turn the wall off" : "Turn the wall on"}
            </Button>
          )}
        </div>
      }
    >
      <div className="space-y-3 text-[13px]">
        <p role="status">
          Wall for <span className="font-mono text-xs">{sessionId.slice(0, 8)}</span>: <strong>{state ? (state.on ? "ON" : "OFF") : "…"}</strong>
        </p>
        {changed && <p className="text-xs text-muted-foreground">The change applies when this chat next starts. Restart it to apply it now.</p>}
        <div className="space-y-1">
          <span className="text-xs text-muted-foreground">Wall log {state ? `(${state.logPath})` : ""}</span>
          <pre aria-label="wall log" className="max-h-56 overflow-auto rounded-md border p-2 font-mono text-[11px] leading-snug whitespace-pre-wrap">
            {state ? (state.log.length ? state.log.join("\n") : "Nothing logged for this chat yet.") : "…"}
          </pre>
        </div>
        <Refusal text={why} />
      </div>
    </AppDialog>
  );
}

function SwapDialog({ sessionId, onClose }: { sessionId: string; onClose: () => void }) {
  const { harnesses, catalog } = useLauncher();
  const record = useDaemon((s) => s.sessions[sessionId]?.record);
  const [pick, setPick] = useState<ExecutorValue>({ harness: record?.provider ?? null, group: null, model: null, effort: null });
  const [name, setName] = useState(record?.displayName ?? "");
  const startMode: SessionMode = record?.planMode ? "plan" : "normal";
  const [mode, setMode] = useState<SessionMode>(startMode);
  // PLAN-MODE-1: a mode-only change does not swap (no process restart, and an agent's session can change mode too).
  const [touched, setTouched] = useState(false);
  const [busy, setBusy] = useState(false);
  const [why, setWhy] = useState<string | null>(null);

  useEffect(() => {
    if (!pick.harness && harnesses.length) setPick((p) => ({ ...p, harness: harnesses.find((h) => h.default)?.id ?? harnesses[0].id }));
  }, [harnesses]); // eslint-disable-line react-hooks/exhaustive-deps

  const submit = (): void => {
    setBusy(true);
    setWhy(null);
    const modeChanged = mode !== startMode;
    const swap = touched || !modeChanged
      ? sessionActions().swap({ sessionId, provider: pick.harness ?? "", model: pick.model ?? undefined, effort: pick.effort ?? undefined, displayName: name })
      : Promise.resolve(null);
    swap
      .then(() => (modeChanged ? sessionActions().setMode(sessionId, mode) : null))
      .then(onClose, (e) => setWhy(String(e)))
      .finally(() => setBusy(false));
  };
  return (
    <AppDialog
      open
      onOpenChange={(o) => !o && onClose()}
      title="Switch provider or model"
      description={record ? `Now: ${record.provider}${record.model ? ` · ${record.model}` : ""}${record.planMode ? " · Plan mode" : ""}` : undefined}
      footer={
        <div className="flex gap-2">
          <Button variant="ghost" size="sm" onClick={onClose}>
            Cancel
          </Button>
          <Button size="sm" disabled={busy || !pick.harness} onClick={submit}>
            Switch
          </Button>
        </div>
      }
    >
      <div className="space-y-3">
        <label htmlFor="swap-name" className="block space-y-1 text-xs">
          <span className="text-muted-foreground">Display name</span>
          <Input id="swap-name" value={name} maxLength={80} placeholder={record?.role ?? "role name"} onChange={(e) => (setName(e.target.value), setTouched(true))} />
          <span className="block text-muted-foreground">Only how this session shows; the role, its mail and permissions stay. Blank = the role name.</span>
        </label>
        <ExecutorPicker idPrefix="swap" value={pick} harnesses={harnesses} catalog={catalog} onChange={(v) => (setPick(v), setTouched(true))} />
        <div className="space-y-1">
          <span className="text-xs text-muted-foreground">Mode</span>
          <ModePicker idPrefix="swap" value={mode} onChange={setMode} />
        </div>
        <Refusal text={why} />
      </div>
    </AppDialog>
  );
}

