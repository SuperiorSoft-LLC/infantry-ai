// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// ASK-GLOBAL-1: the open `infantry_ask` questions of one session, inline above its composer: the same decision card the
// Mail inbox shows. Answering in either place clears both (the daemon's `question` push carries the new state).
import { useState } from "react";
import { sessionQuestions, type OwnerQuestion } from "@infantry/client";
import { DecisionCard, OwnAnswerDialog } from "./decision-card";
import { useAttention } from "./use-mail";

export function SessionDecisions({ sessionId }: { sessionId: string }) {
  const questions = useAttention((s) => s.questions);
  const [other, setOther] = useState<OwnerQuestion | null>(null);
  const mine = sessionQuestions(questions, sessionId);
  if (!mine.length && !other) return null;
  return (
    <>
      <ul className="mb-2 flex flex-col gap-2" aria-label="Questions for you" data-testid="session-decisions">
        {mine.map((q) => (
          <DecisionCard key={q.id} q={q} onOther={setOther} />
        ))}
      </ul>
      <OwnAnswerDialog question={other} onClose={() => setOther(null)} />
    </>
  );
}
