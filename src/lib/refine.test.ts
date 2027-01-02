import { describe, expect, it } from "vitest";
import { problemText, refineView } from "./refine";

const of = (metadata: unknown, refinable = true) =>
  refineView({
    metadata: metadata === null ? null : JSON.stringify(metadata),
    refinable,
  });

describe("refineView", () => {
  it("offers nothing when the pass is off for the image", () => {
    expect(of({}, false).available).toBe(false);
    expect(refineView({ metadata: null }).available).toBe(false);
  });

  it("reads an image that was never refined", () => {
    expect(of(null)).toMatchObject({
      state: "none",
      pending: false,
      ready: false,
      look: "fast",
    });
    expect(refineView({ metadata: "not json", refinable: true }).state).toBe(
      "none",
    );
  });

  it("is pending while queued or running", () => {
    expect(of({ refined: { state: "queued" } }).pending).toBe(true);
    expect(
      of({ refined: { state: "running", started_at: "2026-12-30T18:00:00Z" } })
        .pending,
    ).toBe(true);
  });

  it("says which picture is shown", () => {
    const done = { state: "done", seconds: 33.1 };
    expect(
      of({ refined: done, processing: { engine: "refined" } }),
    ).toMatchObject({ ready: true, look: "refined" });
    expect(of({ refined: done })).toMatchObject({ ready: true, look: "fast" });
    expect(
      of({ refined: done, processing: { engine: "processinator-native" } })
        .look,
    ).toBe("own");
  });

  it("carries why a try ended without a picture", () => {
    const failed = of({
      refined: { state: "failed", reason: "failed", error: "spcc: no stars" },
    });
    expect(failed).toMatchObject({ ready: false, problem: "spcc: no stars" });
    expect(problemText(failed)).toContain("spcc: no stars");
    const down = of({
      refined: {
        state: "failed",
        reason: "unavailable",
        error: "the processing service did not answer: connection refused",
      },
    });
    expect(problemText(down)).toBe(
      "The refining service could not be reached.",
    );
    expect(
      of({ refined: { state: "skipped", reason: "not a FITS image" } }).problem,
    ).toBe("not a FITS image");
    expect(problemText(of({ refined: { state: "done" } }))).toBe("");
  });

  it("ignores a record it does not understand", () => {
    expect(of({ refined: { state: "sideways" } }).state).toBe("none");
  });

  it("names the step in hand while the pass runs", () => {
    const steps = [
      "send",
      "calibrate",
      "sharpen",
      "stretch",
      "denoise",
      "save",
    ];
    const running = (refine_progress: unknown) =>
      refineView({
        metadata: JSON.stringify({ refined: { state: "running" } }),
        refinable: true,
        refine_progress: refine_progress as never,
      }).progress;

    const at = running({ step: "sharpen", percent: 40.4, steps });
    expect(at).toMatchObject({
      label: "Sharpening",
      number: 3,
      percent: 40,
      waiting: false,
    });
    expect(at?.steps.map((s) => s.state)).toEqual([
      "done",
      "done",
      "current",
      "todo",
      "todo",
      "todo",
    ]);
    expect(
      running({ step: "calibrate", percent: null, waiting: true, steps }),
    ).toMatchObject({ number: 2, percent: null, waiting: true });

    // a daemon that says nothing, or something this page does not know
    expect(running(undefined)).toBeNull();
    expect(running({ step: "polish", steps })).toBeNull();
    expect(running({ step: "polish", steps: ["polish"] })?.label).toBe(
      "polish",
    );
    // not running: no steps, whatever is left over
    expect(
      refineView({
        metadata: JSON.stringify({ refined: { state: "done" } }),
        refinable: true,
        refine_progress: { step: "save", steps },
      }).progress,
    ).toBeNull();
  });

  it("says which gradient removal the refined picture was made with", () => {
    expect(of({ refined: { state: "done", gradient: "plane" } }).gradient).toBe(
      "plane",
    );
    // made before there was a choice
    expect(of({ refined: { state: "done" } }).gradient).toBe("full");
    expect(of({ refined: { state: "running" } }).gradient).toBeNull();
    expect(of({}).gradient).toBeNull();
  });

  it("says whether the refined picture's stretch protected its highlights", () => {
    expect(
      of({ refined: { state: "done", gradient: "off", shoulder: 0.85 } })
        .highlightsProtected,
    ).toBe(true);
    expect(of({ refined: { state: "done" } }).highlightsProtected).toBe(false);
    // asked for, not made yet
    expect(
      of({ refined: { state: "running", shoulder_asked: 0.85 } })
        .highlightsProtected,
    ).toBe(false);
  });
});
