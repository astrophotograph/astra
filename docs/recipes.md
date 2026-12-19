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
| the processing dialog's fields (`targetType`, `stretchMethod`, ...) | The dialog. |

The two parameter forms are turned into recipes by
`processing::stretch_recipe` and `processing::params_recipe`, through
`Recipe::from_config`, which processinator guarantees gives the same picture
as the fixed pipeline those forms used to run. Nothing about their output
changed.

An invalid recipe is a 422 and nothing is touched:

```json
{ "error": "invalid_recipe", "step": 1,
  "message": "step 1 (saturation): amount must be between 0 and 4, not 9" }
```

`step` is the index of the step at fault, or null when the recipe as a whole
is wrong (no stretch step, an unknown operation). The message is written to
be shown to whoever, or whatever, wrote the recipe.

Sending a stored recipe back unchanged reproduces the preview byte for byte
(`the_stored_recipe_can_be_sent_back` in `daemon/process.rs`).

## Where the editors open

`src/lib/recipe/recipe.ts` reads the stored processing:

- `stretchStart(metadata)`: the live stretch's four sliders, when the last
  run was a linked MTF stretch.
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
- No editor shows or edits a recipe's steps directly; the two editors each
  produce one fixed shape. A recipe with curves or per-channel stretches can
  be run through the route but not made in the UI.
- The per-target defaults table (`processing::target_defaults`) is still
  code, not built-in recipes.
- The live preview does not run a recipe; it previews the stretch only, as
  before.
