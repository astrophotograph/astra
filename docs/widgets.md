# Widgets

**Status:** an experiment, built 2026-12-18. It asks one question: can the
widget host written for Nous be used in a second app as it is? The answer and
the numbers are at the end.

A widget is a small view over the observation log, written as HTML by a user
or by a model they asked. It lives on the Widgets page. Each one runs in a
sandboxed frame with no network and no access to the app, and sees the
library only through a short list of read-only tools.

## Writing one

A widget has three parts:

- `tool`: the tool call whose result the view shows.
- `args`: that call's arguments, a JSON object.
- `html`: the view.

Write only your own `<style>`, markup and `<script>` (no doctype, no
`<html>`). Astra puts its shell around it (`src/widgets/shell.html`), which
gives the script `astra`:

- `astra.onData((data) => ...)`: `data` is the tool's result, parsed. Called
  at the start and again whenever the library changes, so draw from scratch.
  May be async. An error it throws is shown under the widget and logged.
  The same data is the `detail` of an `astra:data` event on `document`.
- `astra.call(tool, args)`: a promise of another tool's result, parsed.
- `astra.openImage(id)`, `astra.openCollection(id)`, `astra.openTarget(name)`:
  open that place in Astra. Only in answer to a click in the widget.
- `astra.fail(error)` shows a problem under the widget; `astra.fail(null)`
  clears it. `astra.context.theme` is `"dark"`.

HTML that starts with `<!doctype` or `<html` is drawn as it is, as an MCP
Apps view (SEP-1865) that holds the conversation with its host itself.

### Rules

- No network: no fetch, no external script, stylesheet, font or image.
  Inline script and style only; images only as `data:` URLs.
- No `localStorage`, no cookies, no access to the page around the frame.
- Read-only: there is no tool that writes.
- A link opens `astra:image/<id>`, `astra:collection/<id>` or
  `astra:target/<name>` and nothing else, and only what exists.
- Put text into the page with `textContent`, never `innerHTML`: names and
  tags hold whatever was typed.
- Use the host's colours with fallbacks so the view matches the app:
  `--color-background-primary`, `-secondary`, `-tertiary`,
  `--color-text-primary`, `-secondary`, `--color-text-danger`,
  `--color-border-primary`, `--color-ring-primary`, and the chart palette
  `--color-chart-1` to `--color-chart-5`.
- At most 256 KB of HTML. The frame grows to fit, up to 640px.

### Tools

Every list result ends with `total`, `shown` and `truncated`. Hidden images
and archived collections are never included. No tool returns image bytes,
file paths or URLs. An argument a tool does not know is refused by name.

- `list_targets` `{sort?: "integration" | "images" | "recent", limit?}`:
  `{targets: [{name, images, integrationSeconds, firstDate, lastDate,
  latestImageId}]}`. A target is an image's summary; names are grouped case
  aside.
- `list_images` `{target?, collection?, since?, until?, limit?}`, newest
  first: `{images: [{id, name, target, date, collectionId, exposureSeconds,
  frames, integrationSeconds, camera, telescope, filter, favorite, tags,
  solved, objects}]}`. `collection` is an id; `since` and `until` are
  `YYYY-MM-DD` or ISO times. `date` is FITS `DATE-OBS`, else when the image
  was added. `integrationSeconds` is exposure times stacked frames, 0 when
  either is unknown.
- `list_collections` `{template?, limit?}`: `{collections: [{id, name,
  template, sessionDate, favorite, tags, updated}]}`.
- `library_stats` `{}`: `{images, targets, collections, integrationSeconds,
  solved, favorites, firstDate, lastDate, byMonth: [{month, images,
  integrationSeconds}]}`.

### Finding out what went wrong

The card's heading counts problems ("2 problems") and lists them: a script
error with its line in the HTML as written, a request the sandbox blocked, a
tool call that failed, a method or tool the host refused, a view that never
started the conversation.

## How it is put together

- `src/vendor/mcp-apps/`: the host, from Nous. See its README.
- `src/widgets/tools.ts`: the four tools, over data handed in.
- `src/widgets/links.ts`: which links open, and where they lead.
- `src/widgets/shell.html`, `assemble.ts`: the shell and putting a fragment
  into it.
- `src/widgets/theme.ts`: Astra's colour tokens under the standard names.
- `src/widgets/store.ts`: where widgets are kept, and how the stored
  document resolves against the built-ins.
- `src/widgets/builtin.ts`: the two built-in widgets and the starter. They
  are fragments like any other, so they can be edited and reset.
- `src/widgets/refresh.ts`: a widget is given its data again when the
  images or collections in the query cache are invalidated.
- `src/widgets/WidgetCard.tsx`, `src/pages/Widgets.tsx`: the page.

## Checks

- `pnpm test`: Nous's own 51 host tests, unchanged, and 61 for Astra's side.
- `scripts/widgets-browser-check.cjs`: 44 checks in headless Chromium,
  including a widget that tries to fetch, load an image, read the parent
  page, `localStorage` and cookies, call a tool it was not given, send a
  chat message, read a resource, open a link without a click and navigate
  the top window. All are refused. How to run it is at the top of the file.

Not checked: the Tauri desktop app (the page was run in the web build only),
and live refresh end to end (the watcher is unit tested).

## What this is not yet

- Widgets are kept in this browser's localStorage. On the hosted app they
  should follow the user, which means the daemon.
- Nothing lets a model write one: there is no MCP server or chat here, so no
  `create_widget` / `get_widget` with the log, which is how a model fixes its
  own work in Nous.
- A published gallery never carries a widget. If widgets ever sit on a page
  that is published, keep Nous's rule: a published page carries no script a
  model wrote.

## What the experiment found

The host is four files in Nous (766 lines) with 892 lines of tests.

- Copied unchanged, all four compile under Astra's stricter TypeScript
  settings and all 51 tests pass on Astra's React, Vitest and jsdom versions.
- Three things were Nous's and had to become parameters: who the host says
  it is, the platform, and where the theme and colours are read from.
  Unchanged, a view here was told the system's theme (light) in an app that
  is always dark, and got three of thirteen colours, none of them a
  background or text colour. One colour pattern was widened to accept
  `oklch()`. In all, 13 lines changed and 57 added, every addition optional
  with Nous's value as the default, so Nous's tests still pass unchanged.
- The shell needed 24 of its 155 lines changed: the global's name, and the
  link helpers, which name the app's own places.
- Everything else is Astra's: the tools, the links, the storage, the page.
  About 1,230 lines, and none of it could have come from Nous.

So the host is a library, and the patch in `src/vendor/mcp-apps` is close to
what extracting it would take. The tool table, the links and the storage are
a pattern each app writes for itself.
