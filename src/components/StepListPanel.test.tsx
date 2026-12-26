// @vitest-environment jsdom
import { useState } from "react";
import { afterEach, describe, expect, it } from "vitest";
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { View } from "stretchinator";
import { StepListPanel, type StepFault } from "./StepListPanel";
import { recipeSchema, type Recipe } from "@/lib/recipe/recipe";
import {
  addStep,
  listFromRecipe,
  moveStep,
  recipeFromList,
  recipeProblem,
  removeStep,
  rows,
  setStepParams,
  toggleStep,
  type EditorValues,
  type ListEdit,
  type StepList,
} from "@/lib/recipe/step-list";

afterEach(cleanup);

const ID: [number, number][] = [
  [0, 0],
  [1, 1],
];
const plainView = (greenRemoval: number, saturation: number): View => ({
  channels: ["R", "G", "B"].map((id, c) => ({
    id,
    enabled: true,
    color: [0, 1, 2].map((k) => (k === c ? 1 : 0)) as [number, number, number],
    auto: false,
    black: 0.01,
    white: 0.9,
    mid: 0.2,
    curve: ID,
  })),
  linked: true,
  master: ID,
  saturation,
  greenRemoval,
  background: 0.15,
});

const stretch = {
  op: "stretch",
  algorithm: { method: "mtf", bgPercent: 0.2, sigma: 2.5, linked: true },
};
const recipe = (steps: unknown[]) => recipeSchema.parse({ version: 1, steps });

/** What the editor last made, for the tests to read. */
let sent: Recipe;
let sliders: { contrast: number; saturation: number };

/** The panel as the editor holds it: the list, its sliders' values, and
 *  every edit applied to both. */
function Panel({
  stored,
  fault = null,
}: {
  stored: Recipe;
  fault?: StepFault | null;
}) {
  const start = listFromRecipe(stored)!;
  const [list, setList] = useState<StepList>(start.list);
  const [values, setValues] = useState<EditorValues>({
    bgPercent: start.values.bgPercent,
    sigma: start.values.sigma,
    view: plainView(start.values.greenRemoval, start.values.saturation),
    gradient: start.values.gradient,
    calibrate: start.values.calibrate,
    contrast: start.values.contrast,
  });
  const edit = (change: ListEdit | null) => {
    if (!change) return false;
    setList(change.list);
    setValues((v) => ({
      ...v,
      gradient: change.gradient,
      calibrate: change.calibrate,
      contrast: change.contrast,
      view: {
        ...v.view,
        greenRemoval: change.greenRemoval,
        saturation: change.saturation,
      },
    }));
    return true;
  };
  sent = recipeFromList(list, values);
  sliders = { contrast: values.contrast, saturation: values.view.saturation };
  return (
    <StepListPanel
      rows={rows(list, values)}
      isColor
      disabled={false}
      fault={fault}
      problem={recipeProblem(list, values)}
      onToggle={(i) => edit(toggleStep(list, values, i))}
      onRemove={(i) => edit(removeStep(list, values, i))}
      onMove={(i, by) => edit(moveStep(list, values, i, by))}
      onAdd={(op) => edit(addStep(list, values, op))}
      onParams={(i, patch) => edit(setStepParams(list, values, i, patch))}
    />
  );
}

const stored = recipe([
  { op: "gradient" },
  { op: "colorCalibrate" },
  stretch,
  { op: "saturation", amount: 1.4 },
  { op: "contrast", amount: 1.5 },
  { op: "denoise" },
]);

const listed = () =>
  Array.from(document.querySelectorAll("li[data-step]")).map(
    (li) => (li as HTMLElement).dataset.step,
  );
const ops = () => sent.steps.map((s) => (s.enabled ? s.op : `${s.op} (off)`));
const marked = () =>
  Array.from(document.querySelectorAll("li[data-step]"))
    .filter((li) => li.textContent?.includes("not in the preview"))
    .map((li) => (li as HTMLElement).dataset.step);

describe("the step list", () => {
  it("shows the recipe in order, in three groups, with what the canvas misses", () => {
    render(<Panel stored={stored} />);
    expect(listed()).toEqual(ops());
    expect(screen.getByText("Before the stretch")).toBeInTheDocument();
    expect(screen.getByText("After the stretch")).toBeInTheDocument();
    expect(marked()).toEqual(["denoise"]);
    // The sliders' steps say their numbers in words; the carried one after
    // the stretch has fields
    expect(screen.getByText("1.50")).toBeInTheDocument();
    expect(screen.getByLabelText("Noise reduction: scales")).toHaveValue(4);
    expect(screen.queryByLabelText("Contrast: amount")).toBeNull();
  });

  it("the stretch has no switch and nothing to move it with", () => {
    render(<Panel stored={stored} />);
    expect(screen.queryByLabelText("Stretch on")).toBeNull();
    expect(screen.queryByLabelText("Remove Stretch")).toBeNull();
    expect(screen.queryByLabelText("Move Stretch down")).toBeNull();
    // Steps before the stretch switch, and do not move or go
    expect(screen.getByLabelText("Colour calibration on")).toBeChecked();
    expect(screen.queryByLabelText("Remove Colour calibration")).toBeNull();
  });

  it("switching a step off keeps it in the recipe, off", () => {
    render(<Panel stored={stored} />);
    fireEvent.click(screen.getByLabelText("Noise reduction on"));
    expect(ops()).toEqual([
      "gradient",
      "colorCalibrate",
      "stretch",
      "saturation",
      "contrast",
      "denoise (off)",
    ]);
    expect(screen.getByLabelText("Noise reduction on")).not.toBeChecked();
    expect(marked()).toEqual([]);
    fireEvent.click(screen.getByLabelText("Noise reduction on"));
    expect(sent).toEqual(stored);
  });

  it("removing a slider's step puts the slider where it does nothing", () => {
    render(<Panel stored={stored} />);
    fireEvent.click(screen.getByLabelText("Remove Contrast"));
    expect(ops()).toEqual([
      "gradient",
      "colorCalibrate",
      "stretch",
      "saturation",
      "denoise",
    ]);
    expect(sliders.contrast).toBe(1);
  });

  it("moving noise reduction above contrast makes contrast a step with a field", () => {
    render(<Panel stored={stored} />);
    fireEvent.click(screen.getByLabelText("Move Noise reduction up"));
    expect(ops()).toEqual([
      "gradient",
      "colorCalibrate",
      "stretch",
      "saturation",
      "denoise",
      "contrast",
    ]);
    expect(marked()).toEqual(["denoise", "contrast"]);
    expect(sliders.contrast).toBe(1);
    expect(screen.getByLabelText("Contrast: amount")).toHaveValue(1.5);
    // The ends do not move further
    expect(screen.getByLabelText("Move Saturation up")).toBeDisabled();
    expect(screen.getByLabelText("Move Contrast down")).toBeDisabled();
  });

  it("adds a step at the end with its defaults", () => {
    render(<Panel stored={stored} />);
    fireEvent.change(screen.getByLabelText("Add a step"), {
      target: { value: "starReduction" },
    });
    expect(ops().at(-1)).toBe("starReduction");
    expect(screen.getByLabelText("Star reduction: threshold")).toHaveValue(0.8);
    // The menu is back on its prompt, ready for another
    expect(screen.getByLabelText("Add a step")).toHaveValue("");
  });

  it("says so when the recipe is full", () => {
    const full = recipe([
      { op: "gradient" },
      stretch,
      ...Array.from({ length: 30 }, () => ({ op: "denoise" })),
    ]);
    render(<Panel stored={full} />);
    fireEvent.change(screen.getByLabelText("Add a step"), {
      target: { value: "denoise" },
    });
    expect(sent.steps).toHaveLength(32);
    expect(screen.getByRole("status")).toHaveTextContent("The recipe is full");
  });

  it("a number in range is kept; one out of range is marked and not kept", () => {
    render(<Panel stored={stored} />);
    const scales = screen.getByLabelText("Noise reduction: scales");
    fireEvent.change(scales, { target: { value: "6" } });
    expect(sent.steps[5]).toMatchObject({ op: "denoise", scales: 6 });
    expect(scales).toHaveAttribute("aria-invalid", "false");

    fireEvent.change(scales, { target: { value: "12" } });
    expect(sent.steps[5]).toMatchObject({ op: "denoise", scales: 6 });
    expect(scales).toHaveAttribute("aria-invalid", "true");
    expect(scales).toHaveValue(12);
    expect(screen.getByText("1 to 8")).toBeInTheDocument();

    // Emptied while typing: nothing stored, nothing lost
    fireEvent.change(scales, { target: { value: "" } });
    expect(sent.steps[5]).toMatchObject({ op: "denoise", scales: 6 });

    // Leaving the field shows what the recipe holds
    fireEvent.blur(scales);
    expect(scales).toHaveValue(6);
    expect(scales).toHaveAttribute("aria-invalid", "false");
  });

  it("sets the mode of noise reduction", () => {
    render(<Panel stored={stored} />);
    fireEvent.change(screen.getByLabelText("Noise reduction: mode"), {
      target: { value: "soft" },
    });
    expect(sent.steps[5]).toMatchObject({ op: "denoise", mode: "soft" });
  });

  it("marks the step the route refused, with what it said", () => {
    render(
      <Panel
        stored={stored}
        fault={{ step: 5, message: "threshold must be positive" }}
      />,
    );
    const at = document.querySelector('li[data-fault="true"]') as HTMLElement;
    expect(at.dataset.step).toBe("denoise");
    expect(screen.getByRole("alert")).toHaveTextContent(
      "threshold must be positive",
    );
  });

  it("a refusal that names no step is said above the list", () => {
    render(
      <Panel
        stored={stored}
        fault={{ step: null, message: "recipe has no enabled stretch" }}
      />,
    );
    expect(document.querySelector('li[data-fault="true"]')).toBeNull();
    expect(screen.getByRole("alert")).toHaveTextContent(
      "recipe has no enabled stretch",
    );
  });

  it("a curve step has a curve to drag", () => {
    render(
      <Panel
        stored={recipe([
          { op: "gradient" },
          stretch,
          { op: "curve", points: ID },
        ])}
      />,
    );
    expect(marked()).toEqual(["curve"]);
    expect(
      document.querySelector('li[data-step="curve"] svg'),
    ).toBeInTheDocument();
  });
});
