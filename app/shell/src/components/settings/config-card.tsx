// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// One declared config group as a Settings card: a react-hook-form form whose zod schema is built from the field
// declarations (type, min/max, options, required, pattern). A valid change is written at once; an invalid one shows its
// error and writes nothing. A write the daemon refuses is rolled back by the store.
import { useEffect, useMemo } from "react";
import { Controller, useForm, type Resolver } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { RotateCcw } from "lucide-react";
import { z } from "zod";
import { resolved, settingKey, type ConfigField, type ConfigGroup } from "@infantry/client";
import { Button, Chip, Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, ToggleGroup, ToggleGroupItem } from "@infantry/ui";
import { SettingRow, SettingsCard } from "./setting-card";
import { settingsStore, useSettings } from "./use-settings";

const slot = (i: number) => `f${i}`;

/** The zod type of one field. A dotted key is not a form path, so the form uses slots (`f0`, `f1`). */
export function fieldSchema(f: ConfigField): z.ZodType {
  switch (f.type) {
    case "checkbox":
      return z.boolean();
    case "number": {
      let n = z.number("Enter a number");
      if (f.min != null) n = n.min(f.min, `At least ${f.min}`);
      if (f.max != null) n = n.max(f.max, `At most ${f.max}`);
      return z.preprocess((v) => (v === "" || v === null ? undefined : Number(v)), n);
    }
    case "select":
      return f.options?.length ? z.enum(f.options as [string, ...string[]]) : z.string();
    case "multiSelect":
      return z.array(z.string());
    case "text": {
      let s = z.string();
      if (f.required) s = s.min(1, "Required");
      if (f.pattern) s = s.regex(new RegExp(`^(?:${f.pattern})$`), f.patternMessage ?? "Does not match the expected format");
      return s;
    }
    default:
      return z.unknown();
  }
}

export function formValue(f: ConfigField, v: unknown): unknown {
  if (f.type === "checkbox") return v === true;
  if (f.type === "multiSelect") return Array.isArray(v) ? v : [];
  if (f.type === "number") return v == null ? "" : String(v);
  if (f.type === "text" || f.type === "select") return v == null ? "" : String(v);
  return v;
}

function optionLabel(f: ConfigField, o: string): string {
  return f.optionLabels?.[o] ?? o;
}

/** The ONE editor for a declared field (SETTINGS-FIELDS-1): a switch for `checkbox`, a select, toggles for
 *  `multiSelect`, an input for `number`/`text`. `value` is the form value (`formValue`); `onCommit` writes it,
 *  `onChange` only updates the draft. Used by `ConfigCard` and the Settings page's scoped rows. */
export function FieldControl({
  field: f,
  id,
  value,
  disabled,
  invalid,
  placeholder,
  onChange,
  onCommit,
}: {
  field: ConfigField;
  id?: string;
  value: unknown;
  disabled?: boolean;
  invalid?: boolean;
  placeholder?: string;
  onChange: (v: unknown) => void;
  onCommit: (v: unknown) => void;
}) {
  const label = f.label ?? f.key;
  switch (f.type) {
    case "checkbox":
      return <Switch id={id} aria-label={label} disabled={disabled} checked={value === true} onCheckedChange={(v) => onCommit(v)} />;
    case "select":
      return (
        <Select disabled={disabled} value={value == null || value === "" ? undefined : String(value)} onValueChange={(v) => onCommit(v)}>
          <SelectTrigger id={id} aria-label={label} className="w-44">
            <SelectValue placeholder={placeholder} />
          </SelectTrigger>
          <SelectContent>
            {(f.options ?? []).map((o) => (
              <SelectItem key={o} value={o}>
                {optionLabel(f, o)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      );
    case "multiSelect":
      return (
        <ToggleGroup type="multiple" variant="outline" size="sm" aria-label={label} disabled={disabled} value={(value as string[]) ?? []} onValueChange={(v) => onCommit(v)}>
          {(f.options ?? []).map((o) => (
            <ToggleGroupItem key={o} value={o}>
              {optionLabel(f, o)}
            </ToggleGroupItem>
          ))}
        </ToggleGroup>
      );
    case "number":
    case "text":
      return (
        <Input
          id={id}
          aria-label={label}
          className="w-44"
          type={f.type === "number" ? "number" : "text"}
          min={f.min ?? undefined}
          max={f.max ?? undefined}
          step={f.step ?? undefined}
          disabled={disabled}
          aria-invalid={invalid}
          placeholder={placeholder}
          value={String(value ?? "")}
          onChange={(e) => onChange(e.target.value)}
          onBlur={(e) => onCommit(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && onCommit(e.currentTarget.value)}
        />
      );
    default:
      return <span className="font-mono text-xs text-muted-foreground">{JSON.stringify(value)}</span>;
  }
}

export function ConfigCard({ group }: { group: ConfigGroup }) {
  const fields = useMemo(() => [...(group.fields ?? [])].sort((a, b) => (a.order ?? 0) - (b.order ?? 0)), [group.fields]);
  const values = useSettings((s) => s.values);
  const disabled = !!group.readOnly || !!group.locked;
  const schema = useMemo(() => z.object(Object.fromEntries(fields.map((f, i) => [slot(i), fieldSchema(f)]))), [fields]);
  const current = useMemo(() => Object.fromEntries(fields.map((f, i) => [slot(i), formValue(f, resolved(values, group.node, f))])), [fields, values, group.node]);
  const form = useForm<Record<string, unknown>>({ resolver: zodResolver(schema as never) as unknown as Resolver<Record<string, unknown>>, values: current, mode: "onChange" });
  useEffect(() => form.reset(current), [current]); // eslint-disable-line react-hooks/exhaustive-deps

  const commit = async (i: number, raw: unknown) => {
    const f = fields[i];
    form.setValue(slot(i), raw, { shouldValidate: true });
    if (!(await form.trigger(slot(i)))) return;
    const value = f.type === "number" ? Number(raw) : raw;
    if (value !== resolved(settingsStore().getState().values, group.node, f)) settingsStore().getState().set(group.node, f.key, value);
  };
  const reset = (f: ConfigField) => settingsStore().getState().set(group.node, f.key, null);

  return (
    <SettingsCard title={group.title ?? group.group ?? group.node} applies={group.applies}>
      {fields.length === 0 && <p className="py-1 text-xs text-muted-foreground">{group.block ? "Drawn by the plugin; open it from its own tab." : "Nothing to set."}</p>}
      {fields.map((f, i) => {
        const id = `cfg-${group.node}-${f.key}`;
        const overridden = settingKey(group.node, f.key) in values;
        const error = form.formState.errors[slot(i)]?.message as string | undefined;
        return (
          <SettingRow key={f.key} id={id} label={f.label ?? f.key} hint={f.description} error={error}>
            <Chip mono>{overridden ? (f.scope ?? "app") : "default"}</Chip>
            {overridden && !disabled && (
              <Button variant="ghost" size="icon" className="size-6" aria-label={`Reset ${f.label ?? f.key} to its default`} onClick={() => reset(f)}>
                <RotateCcw className="size-3" />
              </Button>
            )}
            <Controller
              control={form.control}
              name={slot(i)}
              render={({ field }) => (
                <FieldControl
                  field={f}
                  id={id}
                  value={field.value}
                  disabled={disabled}
                  invalid={!!error}
                  onChange={(v) => form.setValue(slot(i), v, { shouldValidate: true })}
                  onCommit={(v) => void commit(i, v)}
                />
              )}
            />
          </SettingRow>
        );
      })}
    </SettingsCard>
  );
}
