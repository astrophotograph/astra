/**
 * The live stretch editor's recipe as a list: what Apply runs, in order, in
 * three groups. The steps after the stretch can be switched off, removed,
 * moved, added to, and those the editor has no slider for have a small form
 * over their numbers. No state of its own beyond a field's text while it is
 * being typed: every edit goes to the caller, which holds the list
 * (`@/lib/recipe/step-list`).
 */
import { useState } from "react";
import { ArrowDown, ArrowUp, X } from "lucide-react";
import { CurveEditor } from "stretchinator/react";

import {
  ADDABLE,
  stepLabel,
  type AddableOp,
  type StepRow,
} from "@/lib/recipe/step-list";

export interface StepFault {
  /** The index of the step the route refused. */
  step: number | null;
  message: string;
}

interface StepListPanelProps {
  rows: StepRow[];
  isColor: boolean;
  disabled: boolean;
  /** What the route said about the recipe it was last sent, while the
   *  recipe is still that one. */
  fault?: StepFault | null;
  /** Why the recipe cannot be sent as it stands. */
  problem?: string | null;
  onToggle: (index: number) => void;
  onRemove: (index: number) => void;
  onMove: (index: number, by: -1 | 1) => void;
  /** False when the recipe is full. */
  onAdd: (op: AddableOp) => boolean;
  /** False when the step would not be valid with those numbers. */
  onParams: (index: number, patch: Record<string, unknown>) => boolean;
}

const GROUPS: { id: StepRow["group"]; title: string }[] = [
  { id: "before", title: "Before the stretch" },
  { id: "stretch", title: "Stretch" },
  { id: "after", title: "After the stretch" },
];

const ICON_BUTTON =
  "inline-flex h-5 w-5 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-30 disabled:hover:bg-transparent";
const FIELD =
  "h-6 rounded border border-border bg-background px-1 text-xs text-foreground aria-[invalid=true]:border-red-500";

export function StepListPanel({
  rows,
  isColor,
  disabled,
  fault,
  problem,
  onToggle,
  onRemove,
  onMove,
  onAdd,
  onParams,
}: StepListPanelProps) {
  const unseen = rows.some((r) => !r.previewed);
  const [full, setFull] = useState(false);
  const indexed = rows.map((row, index) => ({ row, index }));

  return (
    <section
      aria-label="Steps"
      className="rounded-lg border border-border bg-card px-4 py-3 text-xs"
    >
      <div className="flex flex-wrap items-baseline gap-2 mb-2">
        <h3 className="font-medium text-foreground">Steps</h3>
        <span className="text-muted-foreground">
          What Apply runs, in order.
          {unseen &&
            " Steps marked \u201cnot in the preview\u201d are applied but not drawn above."}
        </span>
      </div>
      {(problem || (fault && fault.step === null)) && (
        <p role="alert" className="mb-2 text-red-500">
          {problem ?? fault?.message}
        </p>
      )}
      <div className="grid gap-x-6 gap-y-3 sm:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_minmax(0,2fr)]">
        {GROUPS.map((group) => {
          const mine = indexed.filter(({ row }) => row.group === group.id);
          return (
            <div key={group.id}>
              <div className="text-muted-foreground mb-1">{group.title}</div>
              {mine.length === 0 ? (
                <div className="text-muted-foreground/60">Nothing</div>
              ) : (
                <ol className="space-y-1.5">
                  {mine.map(({ row, index }) => (
                    <StepItem
                      key={`${row.op}-${index}`}
                      row={row}
                      index={index}
                      isColor={isColor}
                      disabled={disabled}
                      fault={fault?.step === index ? fault.message : null}
                      onToggle={onToggle}
                      onRemove={onRemove}
                      onMove={onMove}
                      onParams={onParams}
                    />
                  ))}
                </ol>
              )}
              {group.id === "after" && (
                <div className="mt-2 flex items-center gap-2">
                  <select
                    aria-label="Add a step"
                    className={FIELD}
                    value=""
                    disabled={disabled}
                    onChange={(e) => {
                      if (e.target.value)
                        setFull(!onAdd(e.target.value as AddableOp));
                    }}
                  >
                    <option value="">Add a step…</option>
                    {ADDABLE.map((op) => (
                      <option key={op} value={op}>
                        {stepLabel(op)}
                      </option>
                    ))}
                  </select>
                  {full && (
                    <span role="status" className="text-amber-500">
                      The recipe is full: remove a step first.
                    </span>
                  )}
                </div>
              )}
            </div>
          );
        })}
      </div>
    </section>
  );
}

function StepItem({
  row,
  index,
  isColor,
  disabled,
  fault,
  onToggle,
  onRemove,
  onMove,
  onParams,
}: {
  row: StepRow;
  index: number;
  isColor: boolean;
  disabled: boolean;
  fault: string | null;
  onToggle: (index: number) => void;
  onRemove: (index: number) => void;
  onMove: (index: number, by: -1 | 1) => void;
  onParams: (index: number, patch: Record<string, unknown>) => boolean;
}) {
  const { can } = row;
  // A step the editor has a slider for shows its numbers in words; the
  // others, after the stretch, have fields
  const form = row.group === "after" && !row.editable;
  const set = (patch: Record<string, unknown>) => onParams(index, patch);
  return (
    <li
      data-step={row.op}
      data-index={index}
      data-fault={fault ? "true" : undefined}
      className={`${row.enabled ? "" : "text-muted-foreground/60"} ${
        fault
          ? "rounded outline outline-1 outline-offset-2 outline-red-500"
          : ""
      }`}
    >
      <div className="flex flex-wrap items-center gap-x-1.5 gap-y-1">
        {can.toggle && (
          <input
            type="checkbox"
            className="h-3.5 w-3.5 accent-indigo-500"
            checked={row.enabled}
            disabled={disabled}
            aria-label={`${row.label} on`}
            onChange={() => onToggle(index)}
          />
        )}
        <span className={row.enabled ? "text-foreground" : ""}>
          {row.label}
        </span>
        {!form && row.detail && (
          <span className="text-muted-foreground">{row.detail}</span>
        )}
        {!row.enabled && <span>(off)</span>}
        {!row.previewed && (
          <span className="whitespace-nowrap rounded bg-amber-500/15 px-1 text-amber-500">
            not in the preview
          </span>
        )}
        {!isColor &&
          (row.op === "greenRemoval" || row.op === "saturation") &&
          row.enabled && (
            <span className="text-muted-foreground">
              (does nothing to a mono image)
            </span>
          )}
        {(can.up || can.down || can.remove) && (
          <span className="ml-auto inline-flex items-center">
            <button
              type="button"
              className={ICON_BUTTON}
              disabled={disabled || !can.up}
              aria-label={`Move ${row.label} up`}
              onClick={() => onMove(index, -1)}
            >
              <ArrowUp className="h-3.5 w-3.5" />
            </button>
            <button
              type="button"
              className={ICON_BUTTON}
              disabled={disabled || !can.down}
              aria-label={`Move ${row.label} down`}
              onClick={() => onMove(index, 1)}
            >
              <ArrowDown className="h-3.5 w-3.5" />
            </button>
            <button
              type="button"
              className={ICON_BUTTON}
              disabled={disabled || !can.remove}
              aria-label={`Remove ${row.label}`}
              onClick={() => onRemove(index)}
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </span>
        )}
      </div>
      {form && (
        <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 pl-5">
          <StepForm row={row} disabled={disabled} set={set} />
        </div>
      )}
      {fault && (
        <p role="alert" className="mt-1 pl-5 text-red-500">
          {fault}
        </p>
      )}
    </li>
  );
}

/** The fields of one step. The ranges are in the hints; the format decides
 *  (`setStepParams`), and a refused number is marked and not kept. */
function StepForm({
  row,
  disabled,
  set,
}: {
  row: StepRow;
  disabled: boolean;
  set: (patch: Record<string, unknown>) => boolean;
}) {
  const { step } = row;
  const name = row.label;
  switch (step.op) {
    case "denoise":
      return (
        <>
          <NumberField
            label="Scales"
            hint="1 to 8"
            of={name}
            value={step.scales}
            step={1}
            disabled={disabled}
            onCommit={(scales) => set({ scales })}
          />
          <NumberField
            label="Threshold"
            hint="above 0"
            of={name}
            value={step.threshold}
            step={0.5}
            disabled={disabled}
            onCommit={(threshold) => set({ threshold })}
          />
          <label className="inline-flex items-center gap-1">
            <span className="text-muted-foreground">Mode</span>
            <select
              className={FIELD}
              aria-label={`${name}: mode`}
              value={step.mode}
              disabled={disabled}
              onChange={(e) => set({ mode: e.target.value })}
            >
              <option value="hard">hard</option>
              <option value="soft">soft</option>
            </select>
          </label>
        </>
      );
    case "starReduction":
      return (
        <NumberField
          label="Threshold"
          hint="0 to 1"
          of={name}
          value={step.threshold}
          step={0.05}
          disabled={disabled}
          onCommit={(threshold) => set({ threshold })}
        />
      );
    case "contrast":
      return (
        <NumberField
          label="Amount"
          hint="1 to 5"
          of={name}
          value={step.amount}
          step={0.05}
          disabled={disabled}
          onCommit={(amount) => set({ amount })}
        />
      );
    case "saturation":
      return (
        <NumberField
          label="Amount"
          hint="0 to 4"
          of={name}
          value={step.amount}
          step={0.05}
          disabled={disabled}
          onCommit={(amount) => set({ amount })}
        />
      );
    case "greenRemoval":
      return (
        <NumberField
          label="Amount"
          hint="0 to 1"
          of={name}
          value={step.amount}
          step={0.05}
          disabled={disabled}
          onCommit={(amount) => set({ amount })}
        />
      );
    case "curve":
      return (
        <div className={disabled ? "pointer-events-none opacity-60" : ""}>
          <CurveEditor
            points={step.points as [number, number][]}
            onChange={(points) => set({ points })}
            label="Step"
            size={140}
          />
        </div>
      );
    default:
      return row.detail ? (
        <span className="text-muted-foreground">{row.detail}</span>
      ) : null;
  }
}

/**
 * A number of a step. The text is the field's own while it is typed in, so
 * a half-typed or refused number stays visible, marked, without being
 * stored; leaving the field shows the stored number again.
 */
function NumberField({
  label,
  hint,
  of,
  value,
  step,
  disabled,
  onCommit,
}: {
  label: string;
  hint: string;
  /** The step's name, for the accessible name. */
  of: string;
  value: number;
  step: number;
  disabled: boolean;
  onCommit: (value: number) => boolean;
}) {
  const [draft, setDraft] = useState<string | null>(null);
  const [refused, setRefused] = useState(false);
  return (
    <label className="inline-flex items-center gap-1">
      <span className="text-muted-foreground">{label}</span>
      <input
        type="number"
        className={`${FIELD} w-16`}
        aria-label={`${of}: ${label.toLowerCase()}`}
        aria-invalid={refused}
        title={hint}
        step={step}
        value={draft ?? String(value)}
        disabled={disabled}
        onChange={(e) => {
          const text = e.target.value;
          setDraft(text);
          const number = Number(text);
          const kept =
            text.trim() !== "" && Number.isFinite(number) && onCommit(number);
          setRefused(!kept);
        }}
        onBlur={() => {
          setDraft(null);
          setRefused(false);
        }}
      />
      {refused && <span className="text-red-500">{hint}</span>}
    </label>
  );
}
