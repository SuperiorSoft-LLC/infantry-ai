// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// PLAN-MODE-1: the session mode picker (Normal | Plan) shared by the switch dialog and New agent. Zero typing; Normal is
// the working default. Plan = the agent reads and answers only; every change is refused until the owner approves.
import type { SessionMode } from "@infantry/client";
import { ToggleGroup, ToggleGroupItem } from "@infantry/ui";

/** The picked mode shows as the picked role card does (warn border and text); the kit's muted fill is faint on a dialog. */
const PICKED = "data-[state=on]:border-warn data-[state=on]:text-warn";

export const MODE_HINT: Record<SessionMode, string> = {
  normal: "The agent works as usual.",
  plan: "Read and answer only: it proposes a plan; edits, commands with side effects, tickets and spawns are refused until you approve.",
};

export function ModePicker({ idPrefix, value, onChange }: { idPrefix: string; value: SessionMode; onChange: (m: SessionMode) => void }) {
  return (
    <div className="space-y-1 text-xs">
      <ToggleGroup
        type="single"
        id={`${idPrefix}-mode`}
        aria-label="Mode"
        size="sm"
        variant="outline"
        value={value}
        onValueChange={(v) => v && onChange(v as SessionMode)}
      >
        <ToggleGroupItem value="normal" aria-label="Normal" className={PICKED}>
          Normal
        </ToggleGroupItem>
        <ToggleGroupItem value="plan" aria-label="Plan" className={PICKED}>
          Plan
        </ToggleGroupItem>
      </ToggleGroup>
      <span className="block text-muted-foreground">{MODE_HINT[value]}</span>
    </div>
  );
}
