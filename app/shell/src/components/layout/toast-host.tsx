// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// The window's toast stack (@infantry/client createToasts), bottom right, above every dialog (z-[100]: a dialog is z-50, and a refused start from the Board dialog must show). It raises a toast for each daemon frame
// toastOfFrame maps (a refused UI request with no inline view, a pushed notification); `toast()` posts one from code.
// A device notification (`notify_push`) toasts, plays the sound the daemon sent (it applied the notify.* settings)
// and is acked for this device (`notify_ack` {id, device}).
import { useEffect } from "react";
import { createPortal } from "react-dom";
import { useStore } from "zustand";
import { AlertTriangle, CheckCircle2, Info, X, XCircle } from "lucide-react";
import { createToasts, toastOfFrame, type ToastTone, devicePushOf } from "@infantry/client";
import { cn } from "@infantry/ui";
import { daemonStore } from "@/daemon/daemon";
import { openNotice } from "@/components/mail/mail-notice-host";

/** This window's device name for `notify_push` targets and acks. */
const DEVICE = "desktop";

const toasts = createToasts();

/** Post a toast from UI code. */
export function toast(tone: ToastTone, text: string, detail?: string): void {
  toasts.getState().push({ tone, text, detail });
}

const ICON = { info: Info, ok: CheckCircle2, warn: AlertTriangle, error: XCircle } as const;
const TONE = { info: "border-info/50", ok: "border-ok/50", warn: "border-warn/60", error: "border-danger/60" } as const;
const ICON_TONE = { info: "text-info", ok: "text-ok", warn: "text-warn", error: "text-danger" } as const;

/**
 * One daemon frame through this window's host: a code toast for any window; a device notice (`notify_push`) toasts,
 * plays and is acked only where [devicePush] is on, the main window (POPOUT-NOTICE-1: one notice, one sound, one ack).
 */
export function handleToastFrame(env: Parameters<typeof toastOfFrame>[0], devicePush: boolean): void {
  const t = toastOfFrame(env);
  if (t) toasts.getState().push(t);
  if (!devicePush) return;
  const p = devicePushOf(env, DEVICE);
  if (!p) return;
  toasts.getState().push(p.toast);
  if (p.sound) {
    try {
      void new Audio(p.sound).play().catch(() => undefined);
    } catch {
      // no audio device: the toast is enough
    }
  }
  daemonStore().getState().sendFrame({ type: "notify_ack", data: JSON.stringify({ id: p.id, device: DEVICE }) });
}

/** [devicePush]: false in a pop-out window, which shows code toasts only (the main window plays and acks notices). */
export function ToastHost({ devicePush = true }: { devicePush?: boolean } = {}) {
  const list = useStore(toasts, (s) => s.toasts);
  useEffect(() => daemonStore().getState().onFrame((env) => handleToastFrame(env, devicePush)), [devicePush]);
  if (!list.length) return null;
  // Portaled to <body>: a plugin layout draws the shell inside a fixed host element (a stacking context) that would trap z-[100]
  // under the dialogs, which portal to <body> at z-50, so a refused start from the Board dialog toasted underneath it.
  return createPortal(
    <div className="pointer-events-none fixed right-4 bottom-10 z-[100] flex w-80 max-w-[calc(100vw-2rem)] flex-col gap-2" role="status" aria-live="polite">
      {list.map((t) => {
        const Icon = ICON[t.tone];
        return (
          <div key={t.id} className={cn("pointer-events-auto flex items-start gap-2 rounded-lg border-2 bg-card p-2.5 text-[13px] shadow-lg", TONE[t.tone])}>
            <Icon className={cn("mt-0.5 size-4 shrink-0", ICON_TONE[t.tone])} />
            <div
              className={cn("min-w-0 flex-1", t.open && "cursor-pointer")}
              // ASK-GLOBAL-1: a mail or question notice opens that mail (the phone has no OS notification; this is its tap).
              {...(t.open
                ? {
                    role: "button",
                    tabIndex: 0,
                    "data-testid": "toast-open",
                    onClick: () => {
                      openNotice(t.open!);
                      toasts.getState().dismiss(t.id);
                    },
                  }
                : {})}
            >
              <div className="break-words">
                {t.text}
                {t.count > 1 && <span className="ml-1 text-xs text-muted-foreground">×{t.count}</span>}
              </div>
              {t.detail && <div className="mt-0.5 line-clamp-3 text-xs text-muted-foreground">{t.detail}</div>}
            </div>
            <button type="button" aria-label="Dismiss" onClick={() => toasts.getState().dismiss(t.id)} className="text-muted-foreground hover:text-foreground">
              <X className="size-3.5" />
            </button>
          </div>
        );
      })}
    </div>,
    document.body,
  );
}
