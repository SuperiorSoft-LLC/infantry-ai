// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// AVATAR-CONSISTENT-2: the last known face colour of each role, kept in this device's localStorage so a reopened window
// (a pop-out chat) draws the right colour on its first paint, before the daemon answers role_list.
/** The fallback colour when the role (or its colour) is not known. */
export const DEFAULT_ROLE_COLOR = "#6b7cff";

/** AVATAR-CONSISTENT-1: the one colour choice for a role's face, so every window draws the same one. */
export function roleFaceColor(role: { color?: string | null; avatar?: { color?: string | null } | null } | undefined): string {
  return role?.avatar?.color || role?.color || DEFAULT_ROLE_COLOR;
}

const KEY = "infantry.roleColors";

export function readRoleColors(): Record<string, string> {
  try {
    const raw = globalThis.localStorage?.getItem(KEY);
    const v = raw ? (JSON.parse(raw) as unknown) : null;
    return v && typeof v === "object" ? (v as Record<string, string>) : {};
  } catch {
    return {};
  }
}

export function readRoleColor(roleId: string): string | undefined {
  const c = readRoleColors()[roleId];
  return typeof c === "string" ? c : undefined;
}

export function writeRoleColors(colors: Record<string, string>): void {
  try {
    const before = globalThis.localStorage?.getItem(KEY);
    const next = JSON.stringify(colors);
    if (before !== next) globalThis.localStorage?.setItem(KEY, next);
  } catch {
    /* storage refused (private mode, full): the next window waits for the daemon instead */
  }
}
