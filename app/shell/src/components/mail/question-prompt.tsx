// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// ASK-GLOBAL-1: an agent's `infantry_ask` question pops up for the owner on whatever view they are on (the legacy app's
// question popup): the one decision card in the one modal, who asks and for which ticket, the options as buttons (keys
// 1-9 pick one), "Other…" for own words. Several questions queue, oldest first. "Later" puts one off in this window (the
// title-bar badge still counts it); an OS notice click for a question brings every put-off one back. An answer, cancel or
// auto-pick, from any client, clears it here: the `question` push carries the new state.
import { useEffect, useRef, useState } from "react";
import { promptQueue, type OwnerQuestion } from "@infantry/client";
import { AppDialog, Button } from "@infantry/ui";
import { useDaemon } from "@/daemon/daemon";
import { useAgent } from "@/daemon/agents";
import { useUi } from "@/state/ui-state";
import { DecisionCard, OwnAnswerDialog } from "./decision-card";
import { useAttention } from "./use-mail";

export function QuestionPromptHost() {
  const ensureLoaded = useAttention((s) => s.ensureLoaded);
  const reload = useAttention((s) => s.reloadQuestions);
  const questions = useAttention((s) => s.questions);
  const snoozed = useAttention((s) => s.snoozed);
  const open = useDaemon((s) => s.connection.state === "open");
  const [other, setOther] = useState<OwnerQuestion | null>(null);
  useEffect(() => ensureLoaded(), [ensureLoaded]);
  // A reconnect: questions answered or asked while the link was down.
  const was = useRef(open);
  useEffect(() => {
    if (open && !was.current) reload();
    was.current = open;
  }, [open, reload]);
  const queue = promptQueue(questions, snoozed);
  const q = queue[0] ?? null;
  return (
    <>
      {q && !other && <QuestionPrompt q={q} waiting={queue.length} onOther={setOther} />}
      <OwnAnswerDialog question={other} onClose={() => setOther(null)} />
    </>
  );
}

function QuestionPrompt({ q, waiting, onOther }: { q: OwnerQuestion; waiting: number; onOther: (q: OwnerQuestion) => void }) {
  const answer = useAttention((s) => s.answer);
  const snooze = useAttention((s) => s.snooze);
  const set = useUi().set;
  const agent = useAgent(q.sessionId);
  const who = agent?.name ?? q.role ?? q.agentId ?? q.sessionId.slice(0, 8);
  const ticket = agent?.ticketId ? ` · ticket ${agent.ticketId}${agent.ticketTitle ? `: ${agent.ticketTitle}` : ""}` : "";
  // Keys 1-9 pick an option (the legacy popup's keys); typing in a field never does.
  useEffect(() => {
    const onKey = (e: KeyboardEvent): void => {
      const t = e.target as HTMLElement | null;
      if (e.ctrlKey || e.metaKey || e.altKey || t?.closest("input, textarea, [contenteditable=true]")) return;
      const n = Number(e.key);
      if (Number.isInteger(n) && n >= 1 && n <= q.options.length) {
        e.preventDefault();
        answer(q.id, q.options[n - 1].label);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [q, answer]);
  return (
    <AppDialog
      open
      onOpenChange={(o) => !o && snooze(q.id)}
      title={waiting > 1 ? `Question for you (1 of ${waiting})` : "Question for you"}
      description={`From ${who}${ticket}`}
      footer={
        <>
          <Button
            size="sm"
            variant="ghost"
            onClick={() => {
              set("selectedAgentId", q.sessionId);
              snooze(q.id);
            }}
          >
            Open chat
          </Button>
          <Button size="sm" variant="outline" onClick={() => snooze(q.id)}>
            Later
          </Button>
        </>
      }
    >
      <div className="p-4" data-testid="question-prompt">
        <DecisionCard q={q} onOther={onOther} as="article" />
      </div>
    </AppDialog>
  );
}
