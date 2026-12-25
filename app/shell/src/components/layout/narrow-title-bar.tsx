// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// MOBILE-HDR-1: the title bar below the left-panel breakpoint (phone, small tablet, a narrow window).
// Left-panel button, the emblem (no wordmark), the project as an icon, the right-panel button, and a hamburger that
// lists every other action with its label; the attention count is a badge on the hamburger (owner's pick, layout A).
import type { ReactNode } from "react";
import { BarChart3, Bell, Layers, LifeBuoy, Menu, Moon, PanelLeft, PanelRight, Plus, QrCode, Settings, Sun, Wand2, Wrench, type LucideIcon } from "lucide-react";
import { attentionCount, chipQuestionSession, hostLabel } from "@infantry/client";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
  IconButton,
} from "@infantry/ui";
import { useAttention } from "@/components/mail/use-mail";
import { isMobile, useDaemon } from "@/daemon/daemon";
import { askForConnectScreen } from "@/components/connect/connect-screen";
import { useUi } from "@/state/ui-state";
import { BrandEmblem } from "./brand";
import { ProjectPicker } from "./project-picker";
import { WindowControls } from "./window-controls";
import { OsDesktopButton } from "./os-desktop";
import { narrowHeaderPlan, type HeaderActionId } from "./narrow-header";

interface HeaderAction {
  label: string;
  icon: LucideIcon;
  run: () => void;
  pressed?: boolean;
  /** Drawn in the danger color (the wide bar's red +, wand, Assistant and attention). */
  accent?: boolean;
}

/** One owner for what each action is and does; the wide bar's handlers, unchanged. */
function useHeaderActions(): { actions: Record<HeaderActionId, HeaderAction>; attention: number } {
  const ui = useUi();
  const attention = useAttention(attentionCount);
  const askingSession = useAttention((s) => chipQuestionSession(s.questions));
  const actions: Record<HeaderActionId, HeaderAction> = {
    "new-ticket": { label: "New ticket", icon: Plus, accent: true, run: () => ui.set("dialog", "new-ticket") },
    "quick-agent": { label: "Quick agent", icon: Wand2, accent: true, run: () => ui.set("dialog", "new-agent") },
    assistant: {
      label: ui.assistantOpen ? "Close the Assistant" : "Open the Assistant",
      icon: LifeBuoy,
      accent: true,
      pressed: ui.assistantOpen,
      run: () => ui.set("assistantOpen", !ui.assistantOpen),
    },
    attention: {
      label: `${attention} need attention`,
      icon: Bell,
      accent: true,
      run: () => {
        // PARITY-AUDIT-1 #19: one open question opens the chat that asked it; several keep the Attention tab.
        if (askingSession) {
          ui.set("selectedAgentId", askingSession);
          ui.set("sessionTab", "cli");
          return;
        }
        ui.set("rightTab", "attention");
        if (!ui.rightOpen) ui.toggle("rightOpen");
      },
    },
    theme: { label: ui.theme === "dark" ? "Light theme" : "Dark theme", icon: ui.theme === "dark" ? Sun : Moon, run: ui.toggleTheme },
    board: { label: "Board", icon: Layers, run: () => ui.set("dialog", "board") },
    stats: { label: "Stats", icon: BarChart3, run: () => ui.set("dialog", "stats") },
    // PHONE-1: the phone installs nothing (agent tools are the PC's); Scan QR is always one tap away instead.
    setup: isMobile
      ? { label: "Scan QR to connect to a PC", icon: QrCode, run: askForConnectScreen }
      : { label: "Setup", icon: Wrench, run: () => ui.set("dialog", "setup") },
    settings: { label: "Settings", icon: Settings, run: () => ui.set("dialog", "settings") },
  };
  return { actions, attention };
}

function HamburgerMenu({ ids, actions, badge, attention }: { ids: HeaderActionId[]; actions: Record<HeaderActionId, HeaderAction>; badge: boolean; attention: number }) {
  const host = useDaemon((s) => hostLabel(s.connection.url));
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button
          type="button"
          aria-label={badge ? `Menu, ${attention} need attention` : "Menu"}
          data-testid="narrow-hamburger"
          className="relative inline-flex size-10 shrink-0 items-center justify-center rounded-md hover:bg-accent"
        >
          <Menu className="size-5" />
          {badge && (
            <span data-testid="narrow-hamburger-badge" className="absolute -top-0.5 -right-0.5 flex h-4 min-w-4 items-center justify-center rounded-full bg-danger px-1 text-[10px] leading-none font-bold text-white">
              {attention}
            </span>
          )}
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-60">
        <DropdownMenuLabel className="flex items-center gap-1.5 text-xs font-normal text-muted-foreground">
          <span className="size-1.5 rounded-full bg-foreground" /> {host}
        </DropdownMenuLabel>
        <DropdownMenuSeparator />
        {ids.map((id) => {
          const a = actions[id];
          const Icon = a.icon;
          return (
            <DropdownMenuItem key={id} onSelect={a.run} data-testid={`narrow-menu-${id}`} className={a.accent ? "text-danger" : ""}>
              <Icon className={a.accent ? "text-danger" : ""} />
              <span className="flex-1">{a.label}</span>
              {a.pressed && <span className="text-xs text-muted-foreground">on</span>}
            </DropdownMenuItem>
          );
        })}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

export function NarrowTitleBar({ headerActions }: { headerActions?: ReactNode }) {
  const ui = useUi();
  const { actions, attention } = useHeaderActions();
  const plan = narrowHeaderPlan(attention);
  return (
    <header
      data-tauri-drag-region
      data-testid="narrow-title-bar"
      className="flex h-14 min-w-0 shrink-0 items-center gap-1 overflow-hidden border-b bg-background px-1.5 select-none"
    >
      <IconButton label={ui.leftOpen ? "Hide agents" : "Show agents"} onClick={() => ui.toggle("leftOpen")}>
        <PanelLeft />
      </IconButton>
      <BrandEmblem className="size-7 shrink-0" />
      <ProjectPicker compact />
      <div data-tauri-drag-region className="h-full min-w-2 flex-1" />
      <IconButton label={ui.rightOpen ? "Hide side panel" : "Show side panel"} aria-pressed={ui.rightOpen} data-testid="narrow-right-panel" onClick={() => ui.toggle("rightOpen")}>
        <PanelRight />
      </IconButton>
      <HamburgerMenu ids={plan.menu} actions={actions} badge={plan.menuBadge} attention={attention} />
      {/* Desktop app only (HC-1 host.window); a browser or a phone renders nothing here. */}
      {headerActions}
      <OsDesktopButton />
      <WindowControls />
    </header>
  );
}
