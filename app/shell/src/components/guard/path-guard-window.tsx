// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// PATH-SCOPE-3: the place guard's permission prompt as ONE app window (the one modal, AppDialog), never a native dialog
// and never inside a session's composer, so it cannot hide behind another panel. Every client that gets `prompt_request`
// draws it (paired computers, the phone, a remote), because the card is the daemon's frame. Two answers only: Allow once
// and Deny; closing the window (X, Esc, a click outside) is Deny. Prompts queue oldest first; the window counts the rest,
// and the page's window manager (the OS dock under BattalionOS) gets a badge with that count.
import { useEffect, useMemo, useRef } from "react";
import { guardPrompts, popoutWindows, type GuardInfo, type OpenPrompt, type WindowHandle } from "@infantry/client";
import { AppDialog, Button, Chip } from "@infantry/ui";
import { usePrompts } from "@/components/session/use-prompts";

export const ALLOW_ONCE = "Allow once";
export const DENY = "Deny";

const WANTS: Record<string, string> = { write: "write to", run: "run a command in", worktree: "create a worktree in" };

/** The sentence the window leads with. */
export function wantsText(g: GuardInfo): string {
  return WANTS[g.wants] ?? "use";
}

/** The window's body for one prompt; pure, so it is tested without a store. */
export function GuardBody({ p, waiting }: { p: OpenPrompt; waiting: number }) {
  const g = p.guard!;
  return (
    <div className="space-y-3 text-sm" data-testid="path-guard-body">
      {g.guardOff && (
        <p className="rounded-md border border-amber-500/40 bg-amber-500/10 p-2 text-xs" data-testid="guard-off-note">
          The folder guard is switched off in Settings, so nothing stops this from going ahead except your answer here.
        </p>
      )}
      <dl className="grid grid-cols-[6rem_1fr] gap-x-3 gap-y-1">
        <dt className="text-muted-foreground">Agent</dt>
        <dd>{g.agent ?? p.sessionId.slice(0, 8)}</dd>
        <dt className="text-muted-foreground">Ticket</dt>
        <dd>{g.ticket ?? "none"}</dd>
        <dt className="text-muted-foreground">Wants to</dt>
        <dd>{wantsText(g)}</dd>
        <dt className="text-muted-foreground">Path</dt>
        <dd className="font-mono text-xs break-all">{g.paths.map((x) => <div key={x}>{x}</div>)}</dd>
      </dl>
      <p className="text-xs text-muted-foreground">That is outside the folders this agent may use. No answer is a Deny.</p>
      {waiting > 0 && <Chip tone="amber">{`${waiting} more waiting`}</Chip>}
    </div>
  );
}

export function PathGuardWindow() {
  const open = usePrompts((s) => s.open);
  const answer = usePrompts((s) => s.answer);
  const queue = useMemo(() => guardPrompts(open), [open]);
  const first = queue[0];
  const count = queue.length;

  // The page's window manager (the OS dock under BattalionOS) shows one entry while anything is open, badged with the count.
  const handle = useRef<WindowHandle | null>(null);
  useEffect(() => {
    if (count === 0) return;
    let gone = false;
    popoutWindows()
      .then((w) => w.open({ key: "path-guard", kind: "inline", title: "Permission needed", state: "normal" }))
      .then((h) => {
        if (gone) return void h.close();
        handle.current = h;
        void h.set({ badge: { count: countRef.current }, attention: true });
      })
      .catch(() => {});
    return () => {
      gone = true;
      void handle.current?.close();
      handle.current = null;
    };
  }, [count > 0]); // eslint-disable-line react-hooks/exhaustive-deps
  const countRef = useRef(count);
  countRef.current = count;
  useEffect(() => void handle.current?.set({ badge: { count }, attention: true }), [count]);

  if (!first) return null;
  const decide = (label: string) => void answer(first.promptId, [label]);
  return (
    <AppDialog
      open
      onOpenChange={(o) => !o && decide(DENY)}
      title="Permission needed"
      description={count > 1 ? `${count} permission prompts waiting` : undefined}
      footer={
        <>
          <Button variant="destructive" onClick={() => decide(DENY)}>{DENY}</Button>
          <Button onClick={() => decide(ALLOW_ONCE)}>{ALLOW_ONCE}</Button>
        </>
      }
    >
      <GuardBody p={first} waiting={count - 1} />
    </AppDialog>
  );
}
