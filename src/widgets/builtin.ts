/**
 * The widgets Astra comes with. They are written the way a user's are (a
 * tool call and a fragment of HTML), so each can be opened, changed and
 * put back: an edited built-in is stored over the original, and "Reset"
 * drops the stored copy.
 */
import type { WidgetDefinition } from "./store";

const INTEGRATION_BY_TARGET = `<style>
  .row { display: grid; grid-template-columns: minmax(6em, 14em) 1fr 5em; gap: 10px;
         align-items: center; padding: 3px 0; cursor: pointer; }
  .row:hover .name { text-decoration: underline; }
  .name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .track { height: 8px; border-radius: 4px; background: var(--color-background-tertiary, #8882); }
  .bar { height: 100%; border-radius: 4px; background: var(--color-chart-1, #6366f1); }
  .time { text-align: right; font-variant-numeric: tabular-nums;
          color: var(--color-text-secondary, #888); }
  .note { color: var(--color-text-secondary, #888); margin-top: 6px; }
</style>
<div id="rows"></div>
<div id="note" class="note"></div>
<script>
  const hours = (seconds) =>
    seconds >= 3600 ? (seconds / 3600).toFixed(1) + " h"
    : seconds >= 60 ? Math.round(seconds / 60) + " min"
    : seconds > 0 ? Math.round(seconds) + " s" : "—";
  const el = (tag, className, text) => {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  };
  astra.onData((data) => {
    const rows = document.getElementById("rows");
    rows.replaceChildren();
    const most = Math.max(1, ...data.targets.map((t) => t.integrationSeconds));
    for (const target of data.targets) {
      const row = el("div", "row");
      row.title = target.images + (target.images === 1 ? " image" : " images");
      row.appendChild(el("div", "name", target.name));
      const track = el("div", "track");
      const bar = el("div", "bar");
      bar.style.width = (100 * target.integrationSeconds / most).toFixed(1) + "%";
      track.appendChild(bar);
      row.appendChild(track);
      row.appendChild(el("div", "time", hours(target.integrationSeconds)));
      row.addEventListener("click", () => astra.openTarget(target.name).catch(astra.fail));
      rows.appendChild(row);
    }
    document.getElementById("note").textContent =
      data.total === 0 ? "No images with a target yet."
      : data.truncated ? "Top " + data.shown + " of " + data.total + " targets." : "";
  });
</script>
`;

const LIBRARY_AT_A_GLANCE = `<style>
  .totals { display: flex; flex-wrap: wrap; gap: 18px 28px; }
  .total b { display: block; font-size: 22px; font-weight: 600; font-variant-numeric: tabular-nums; }
  .total span, .axis { color: var(--color-text-secondary, #888); font-size: 12px; }
  .months { display: flex; align-items: flex-end; gap: 3px; height: 72px; margin-top: 16px; }
  .month { flex: 1; min-width: 3px; border-radius: 2px 2px 0 0;
           background: var(--color-chart-2, #80cbc4); }
  .axis { display: flex; justify-content: space-between; margin-top: 4px; }
</style>
<div id="totals" class="totals"></div>
<div id="months" class="months"></div>
<div id="axis" class="axis"></div>
<script>
  const total = (value, label) => {
    const box = document.createElement("div");
    box.className = "total";
    const b = document.createElement("b");
    b.textContent = value;
    const span = document.createElement("span");
    span.textContent = label;
    box.append(b, span);
    return box;
  };
  astra.onData((data) => {
    document.getElementById("totals").replaceChildren(
      total(data.images, "images"),
      total(data.targets, "targets"),
      total((data.integrationSeconds / 3600).toFixed(1) + " h", "integration"),
      total(data.solved, "plate solved"),
      total(data.collections, "collections"),
    );
    const months = document.getElementById("months");
    months.replaceChildren();
    const most = Math.max(1, ...data.byMonth.map((m) => m.images));
    for (const month of data.byMonth) {
      const bar = document.createElement("div");
      bar.className = "month";
      bar.style.height = Math.max(2, 100 * month.images / most) + "%";
      bar.title = month.month + ": " + month.images + (month.images === 1 ? " image" : " images");
      months.appendChild(bar);
    }
    const axis = document.getElementById("axis");
    axis.replaceChildren();
    if (data.byMonth.length) {
      const first = document.createElement("span");
      first.textContent = data.byMonth[0].month;
      const last = document.createElement("span");
      last.textContent = data.byMonth[data.byMonth.length - 1].month;
      axis.append(first, last);
    }
  });
</script>
`;

export const BUILTIN_WIDGETS: readonly WidgetDefinition[] = [
  {
    id: "builtin.library",
    title: "Library at a glance",
    tool: "library_stats",
    args: {},
    html: LIBRARY_AT_A_GLANCE,
  },
  {
    id: "builtin.integration",
    title: "Integration time by target",
    tool: "list_targets",
    args: { sort: "integration", limit: 15 },
    html: INTEGRATION_BY_TARGET,
  },
];

/** What a new widget starts as: enough to see the data and the plumbing. */
export const STARTER_WIDGET: Omit<WidgetDefinition, "id"> = {
  title: "New widget",
  tool: "list_targets",
  args: { sort: "recent", limit: 5 },
  html: `<style>
  li { padding: 2px 0; }
</style>
<ul id="list"></ul>
<script>
  // \`data\` is what the widget's tool returned. Runs at the start and again
  // whenever the library changes; an error thrown here is shown under the widget.
  astra.onData((data) => {
    const list = document.getElementById("list");
    list.replaceChildren();
    for (const target of data.targets) {
      const item = document.createElement("li");
      item.textContent = target.name + ": " + target.images + " images";
      list.appendChild(item);
    }
  });
</script>
`,
};
