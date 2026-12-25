// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// The banner a tab shows when the daemon refused what it asked, with a Dismiss (moved into the kit by WEBUI-1).
// TEXT-MISC-1: the one refusal banner; `onDismiss` is optional (a dialog's refusal has no Dismiss), `dismissLabel`
// names the button, and `className` adjusts spacing where the banner sits inside a stacked list.
import { Button } from "../components/button";
import { cn } from "../lib/utils";

export function RefusalBanner({
  text,
  onDismiss,
  dismissLabel = "Dismiss",
  className,
}: {
  text: string | null | undefined;
  onDismiss?: () => void;
  dismissLabel?: string;
  className?: string;
}) {
  if (!text) return null;
  return (
    <div role="alert" className={cn("mb-3 flex items-center justify-between gap-2 rounded-lg border border-danger/60 bg-danger/10 px-3 py-2 text-xs text-danger", className)}>
      <span className="min-w-0 break-words">{text}</span>
      {onDismiss && (
        <Button variant="ghost" size="xs" onClick={onDismiss}>
          {dismissLabel}
        </Button>
      )}
    </div>
  );
}
