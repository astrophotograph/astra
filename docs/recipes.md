# Processing recipes

Every time Astra processes an image itself, it records the steps it ran, in
order and with their numbers, as a **recipe**. The recipe is stored with the
image, so the next time you process that image the editor opens where you
left off, not on the defaults.

This page is about the daemon (web and hosted) path. The desktop app's own
commands (`regenerate_preview`, `process_fits_image`) do not record a recipe
yet; see "Not done" below.

## What is stored

`metadata.processing` on the image row, written by `POST /api/images/{id}/process`:

```json
{
  "processed_at": "2026-12-18T20:00:00Z",
  "engine": "processinator-native",
  "params": { "stretchMethod": "mtf", "bgPercent": 0.2, "...": "..." },
  "recipe": {
    "version": 1,
    "name": "Live stretch",
    "autocrop": true,
    "linkedNormalization": false,
    "steps": [
      { "op": "gradient", "order": 2, "sigma": 2.5 },
      { "op": "stretch",
        "algorithm": { "method": "mtf", "bgPercent": 0.2, "sigma": 2.5, "linked": true },
        "shadowRule": "quietest" },
      { "op": "greenRemoval", "amount": 0.5 },
      { "op": "saturation", "amount": 1.25 }
    ]
  }
}
```

- `recipe` is the record. The format, its rules and its error messages are
  processinator's (`processinator-rs/src/recipe.rs`, README "Recipes").
- `params` is a flat summary of the recipe, kept because it was there first
  and other readers use it. A recipe can say things it cannot: the order of
  steps, a curve, a per-channel stretch.
- An image whose preview was attached from outside Astra has
  `engine: "external"` and no recipe: no recipe of ours made it.
- Images processed before recipes existed have `params` only. The editors
  fall back to it.

Only the latest run is kept. There is no history of recipes and no library of
named ones.

## The route

`POST /api/images/{id}/process` takes one of three bodies. Whichever is
sent, the response carries `recipe`, the recipe that ran.

| Body | Meaning |
| --- | --- |
| `{ "recipe": { ... } }` | Run this recipe. Every other field is ignored. |
| `{ "stretchMethod": "mtf", "bgPercent", "sigma", "greenRemoval", "saturation" }` | The live stretch's sliders. |
| the same with `"view": { ... }` | The live stretch with curves or a stretch per channel. |
| the processing dialog's fields (`targetType`, `stretchMethod`, ...) | The dialog. |

The two parameter forms are turned into recipes by
`processing::stretch_recipe` and `processing::params_recipe`, through
`Recipe::from_config`, which processinator guarantees gives the same picture
as the fixed pipeline those forms used to run. Nothing about their output
changed.

### The live stretch's view

The live stretch editor draws with a stretchinator view: per channel a
black point, white point, midtone and curve, then green removal, saturation
and a curve for the whole picture. When the view is a linked stretch with no
curves, the four sliders say all of it, the editor sends no view, and the
recipe is the one above (`gradient`, `stretch`, `greenRemoval`,
`saturation`), unchanged since before views existed.

Otherwise the editor sends the view, and `processing::view_recipe` makes

```json
{ "steps": [
    { "op": "gradient", "order": 2, "sigma": 2.5 },
    { "op": "view", "sigma": 3.0, "shadowRule": "quietest", "view": { "...": "..." } }
] }
```

The steps before the stretch are the same as without a view, because the
editor's pixels came from them. The `view` step is processinator's
`apply_view`, the same arithmetic as the browser's shader (processinator
and stretchinator are pinned to shared fixtures). Two cases:

- `view.linked: true` (curves on a linked stretch): the channels' stretch
  numbers in the view are ignored and solved again at full resolution from
  `bgPercent` (written into `view.background`) and `sigma`, as the plain
  live stretch does.
- `view.linked: false` (a stretch per channel): the view's numbers are used
  as they are. The editor never sends `auto: true`; it writes out the
  numbers it drew with.

A `view` step always gives a three-channel picture, also for a mono image
(grey in all three). A view that is not one is a 422 with
`"error": "invalid_view"` and nothing is touched.

The desktop command `regenerate_preview` takes the same `view` and runs the
same recipe, but, like the rest of the desktop path, records nothing.

### Errors

An invalid recipe is a 422 and nothing is touched:

```json
{ "error": "invalid_recipe", "step": 1,
  "message": "step 1 (saturation): amount must be between 0 and 4, not 9" }
```

`step` is the index of the step at fault, or null when the recipe as a whole
is wrong (no stretch step, an unknown operation, more than 32 steps). The
message is written to be shown to whoever, or whatever, wrote the recipe.

A recipe holds at most 32 steps, switched-off ones included (processinator's
`MAX_RECIPE_STEPS`, mirrored as `MAX_RECIPE_STEPS` in `recipe.ts`; since
2026-12-19). Before that nothing bounded the number, and steps after the
stretch may repeat, so one request could hold a core for a long time.

The live stretch's own numbers are checked the same way and before anything
runs: an out-of-range `contrast` or `saturation` is a 422 `invalid_view` when
a view was sent and a 422 `invalid_params` when not. Until 2026-12-19 the
second case was a 500 after the FITS had been fetched.

Sending a stored recipe back unchanged reproduces the preview byte for byte
(`the_stored_recipe_can_be_sent_back` in `daemon/process.rs`).

## Where the editors open

`src/lib/recipe/recipe.ts` reads the stored processing:

- `stretchStart(metadata)`: the live stretch's four sliders, when the last
  run was a linked MTF stretch; and also the view, when the last run was a
  `view` step. The editor then opens in the same mode with the same curves
  and numbers (`startState` in `src/lib/stretch/view-state.ts`; a linked
  view's channel numbers are solved again from this image's payload).
- `dialogStart(metadata)`: the processing dialog's form, when the last run
  used a stretch the dialog offers.

Each also says whether the editor shows the whole of that run (`complete`).
When it does not (the recipe had a curve, say, sent by another client), the
editor says that applying from here replaces those steps. Both editors show
that they opened on the last run and offer "Use defaults".

The dialog opens with the target type on "Auto-detect" even if the last run
resolved a type: choosing a type loads that type's defaults over the form.
The numbers it opens on are explicit, so the type no longer decides them.

`src/lib/recipe/recipe-examples.json` is a copy of processinator's
`tests/fixtures/recipe-examples.json`; the TypeScript schema must accept and
refuse the same documents as the Rust one. Copy it again when the format
changes.

## Not done

- The desktop app's local commands do not record a recipe.
- The web live stretch lists the steps of the run it will make and keeps
  the ones it has no control for (since 2026-12-19, slice 1 of the step
  list). `src/lib/recipe/step-list.ts` splits a stored recipe into the part
  the editor's controls own (the gradient switch, the stretch or view, green
  removal, saturation, contrast) and the steps it only carries (colour
  calibration, `denoise`, `starReduction`, a `curve` step, anything switched
  off, and a slider's step that sits where the slider cannot put it), and
  `recipeFromList` puts them back together. Apply on the web sends
  `{ "recipe": ... }`; the `stretchMethod: "mtf"` body remains for API
  clients and the desktop. Carried steps the canvas does not draw are marked
  "not in the preview". For the editor's own shapes the recipe is the one
  the daemon's builders make from the same numbers:
  `src/lib/recipe/live-recipes.json` is written by a Rust test
  (`live_recipes_fixture_is_what_the_builders_make`, rerun with
  `UPDATE_FIXTURES=1`) and the TypeScript tests require the same recipes.
  An earlier revision of this list said no editor shows a recipe's steps
  and that opening on such a recipe and applying replaced them; on the web
  neither is true now. The list is read-only: switching carried steps off,
  adding, removing and moving them is the next slice, so a `curve` step or
  `denoise` still cannot be made in the UI. The desktop editor is unchanged.
- The live stretch has one switch over the steps before the stretch:
  "Remove gradient" (since 2026-12-19). Off, the `gradient` step stays in
  the recipe with `"enabled": false`, and the editor opens that way again.
  The preview's payload is the output of those steps, so the switch fetches
  another payload (`stretch-data?gradient=0`, its own ETag; desktop:
  `get_stretch_data { gradient: false }`), and Apply carries the same
  switch as `backgroundRemoval: false`. Both go through
  `processing::stretch_recipe` / `view_recipe` and
  `stretch::display::build_stretch_payload` with one boolean, which is what
  keeps preview and Apply from disagreeing. An earlier revision of this
  list said there was no gradient toggle.
- The live stretch has a contrast slider (since 2026-12-19). It is not in
  the view: Apply sends it as the body's `contrast` (desktop:
  `regenerate_preview { contrast }`), and above 1 it becomes a `contrast`
  step at the very end of the recipe, after the view, or after green removal
  and saturation when there is no view (`processing::with_contrast`). Last is
  where the preview draws it: stretchinator's renderer applies contrast after
  the master curve, around the mean of the picture, which `viewMean`
  estimates from the preview's own pixels. `Recipe::from_config` puts
  contrast right after the stretch, the batch pipeline's order; a recipe
  stored that way opens with the slider set and the note that the editor does
  not show that run in full. The saved image takes the mean of the
  full-resolution picture and the preview that of its downsampled payload, so
  with contrast on the two agree closely, not to the last level.
  processinator's `contrast` step is pinned to stretchinator's arithmetic by
  `contrast-vectors.json`. An earlier revision of this list said there was no
  contrast.
- There is still no arcsinh or log stretch in the live editor.
- The per-target defaults table (`processing::target_defaults`) is still
  code, not built-in recipes.
- The live preview does not run a recipe; it draws the view (stretch,
  curves, green removal, saturation) on the payload, which is the output of
  the fixed steps before the stretch.
