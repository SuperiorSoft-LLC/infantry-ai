// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// BOARD-CHECKOUT-2: the board's "+ Checkout" title, typed inline in the toolbar (no window.prompt: native dialogs are
// unreliable in the Tauri/WebView2 shell). Enter creates, Esc cancels, an empty title is refused.
import { useState } from "react";
import { Flag } from "lucide-react";
import { Input } from "@infantry/ui";

/** What a key press in the title box does: create (a non-empty title), cancel, refuse (Enter on blank), or nothing. */
export function checkoutKey(key: string, value: string): "create" | "cancel" | "refuse" | null {
  if (key === "Escape") return "cancel";
  if (key === "Enter") return value.trim() ? "create" : "refuse";
  return null;
}

export function CheckoutTitleInput({ onCreate, onCancel }: { onCreate: (title: string) => void; onCancel: () => void }) {
  const [value, setValue] = useState("");
  const [refused, setRefused] = useState(false);
  return (
    <div className="flex items-center gap-1.5">
      <Flag className="size-3.5 shrink-0 text-warn" aria-hidden />
      <Input
        autoFocus
        value={value}
        placeholder="Checkpoint title, Enter to add"
        aria-label="Checkpoint title"
        aria-invalid={refused || undefined}
        className="h-8 w-56"
        onChange={(e) => {
          setValue(e.target.value);
          setRefused(false);
        }}
        onBlur={() => !value.trim() && onCancel()}
        onKeyDown={(e) => {
          const act = checkoutKey(e.key, value);
          if (!act) return;
          e.preventDefault();
          // Esc closes this box, never the board dialog under it.
          e.stopPropagation();
          if (act === "cancel") onCancel();
          else if (act === "refuse") setRefused(true);
          else onCreate(value.trim());
        }}
      />
    </div>
  );
}
