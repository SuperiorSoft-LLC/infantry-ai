// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// CONFIRM-1: the one confirm step for a delete (or any action that can't be taken back), built on AppDialog.
import { useState, type ReactNode } from "react";
import { Trash2 } from "lucide-react";
import { Button } from "../components/button";
import { AppDialog } from "./app-dialog";

export function ConfirmDialog({
  open,
  onCancel,
  onConfirm,
  title,
  description,
  confirmLabel = "Delete",
  destructive = true,
  children,
}: {
  open: boolean;
  onCancel: () => void;
  onConfirm: () => void;
  title: string;
  description?: string;
  confirmLabel?: string;
  /** false for a non-destructive confirm (e.g. Sign out): the confirm button uses the default style. */
  destructive?: boolean;
  children?: ReactNode;
}) {
  return (
    <AppDialog
      open={open}
      onOpenChange={(o) => !o && onCancel()}
      title={title}
      description={description}
      footer={
        <>
          <Button variant="ghost" autoFocus onClick={onCancel}>
            Cancel
          </Button>
          <Button variant={destructive ? "destructive" : "default"} aria-label={`Confirm ${confirmLabel.toLowerCase()}`} onClick={onConfirm}>
            {confirmLabel}
          </Button>
        </>
      }
    >
      {children ?? <p className="text-sm text-muted-foreground">This can't be undone.</p>}
    </AppDialog>
  );
}

/** The destructive "Delete" button of an editor footer, with the ConfirmDialog step before `onConfirm` runs. */
export function ConfirmDeleteButton({
  onConfirm,
  title,
  description,
  label = "Delete",
  children,
}: {
  onConfirm: () => void;
  title: string;
  description?: string;
  label?: string;
  children?: ReactNode;
}) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <Button variant="destructive" size="sm" onClick={() => setOpen(true)}>
        <Trash2 /> {label}
      </Button>
      <ConfirmDialog
        open={open}
        onCancel={() => setOpen(false)}
        onConfirm={() => {
          setOpen(false);
          onConfirm();
        }}
        title={title}
        description={description}
        confirmLabel={label}
      >
        {children}
      </ConfirmDialog>
    </>
  );
}
