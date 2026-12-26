// A real-browser check of the live stretch editor: headless Chromium against
// the Vite dev server in web mode, with the daemon's API answered here. It
// serves a synthetic display payload (version 2, built below), opens the
// editor, and checks the picture against stretchinator's reference renderer,
// then curves, the per-channel mode, what Apply sends, and reopening on a
// stored view.
//
//   pnpm exec vite --mode web --port 47199 --host 127.0.0.1     (in another shell)
//   PLAYWRIGHT_CORE=/path/to/node_modules/playwright-core \
//     node scripts/stretch-browser-check.cjs http://127.0.0.1:47199
//
// playwright-core is not a dependency of this repo: point PLAYWRIGHT_CORE at
// an installed copy whose Chromium is downloaded (`npx playwright install
// chromium` leaves one under ~/.npm/_npx). Exit status 0 when every check
// passed. STRETCH_SHOT=/some/dir saves pictures of the page there.
const path = require("node:path");
const zlib = require("node:zlib");
const { chromium } = require(process.env.PLAYWRIGHT_CORE || "playwright-core");

const BASE = process.argv[2] || "http://127.0.0.1:47199";
const SHOTS = process.env.STRETCH_SHOT;
const W = 300;
const H = 200;
const BINS = 1 << 16;

// --- a synthetic colour frame: sky with a gradient and noise, a few stars,
// each channel at its own level so a linked stretch has something to keep
function frame() {
  let seed = 12345;
  const rand = () => ((seed = (seed * 1103515245 + 12345) & 0x7fffffff) / 0x7fffffff);
  const levels = [0.1, 0.12, 0.08];
  const stars = Array.from({ length: 40 }, () => [rand() * W, rand() * H, 0.2 + rand() * 0.8]);
  return levels.map((level) => {
    const plane = new Float32Array(W * H);
    for (let y = 0; y < H; y++) {
      for (let x = 0; x < W; x++) {
        let v = level + 0.02 * (x / W) + (rand() - 0.5) * 0.02;
        for (const [sx, sy, amp] of stars) {
          const d2 = (x - sx) ** 2 + (y - sy) ** 2;
          if (d2 < 60) v += amp * Math.exp(-d2 / 6);
        }
        plane[y * W + x] = Math.min(Math.max(v, 0.0005), 1);
      }
    }
    return plane;
  });
}

function stats(plane, keep) {
  const values = Array.from(plane).filter(keep).sort((a, b) => a - b);
  const at = (q) => values[Math.min(values.length - 1, Math.floor(q * values.length))];
  const median = at(0.5);
  const deviations = values.map((v) => Math.abs(v - median)).sort((a, b) => a - b);
  return { median, p25: at(0.25), mad: deviations[Math.floor(deviations.length / 2)], count: values.length };
}

function payload(planes) {
  const header = {
    version: 2, width: W, height: H, channels: planes.length, fullWidth: W, fullHeight: H,
    histBins: BINS, pixelFormat: "f32",
    stats: planes.map((p) => stats(p, (v) => v > 0 && v < 1)),
    linkedStats: planes.length > 1 ? planes.map((p) => stats(p, (v) => v > 0)) : [],
    refChannel: Math.min(1, planes.length - 1), greenRemoval: 0.5, saturation: 1.25,
  };
  let json = JSON.stringify(header);
  while (Buffer.byteLength(json) % 4) json += " ";
  const head = Buffer.alloc(4);
  head.writeUInt32LE(Buffer.byteLength(json));
  const hists = planes.map((p) => {
    const hist = new Uint32Array(BINS);
    for (const v of p) if (v > 0) hist[Math.min(BINS - 1, Math.floor(v * BINS))]++;
    return Buffer.from(hist.buffer);
  });
  return { header, bytes: Buffer.concat([head, Buffer.from(json), ...hists, ...planes.map((p) => Buffer.from(p.buffer))]) };
}

const image = (metadata) => ({
  id: "img-1", user_id: "u1", collection_id: null, filename: "m31.fit", url: null, summary: "M 31",
  description: null, content_type: "image/fits", favorite: false, tags: null, visibility: null,
  location: null, annotations: null, metadata: JSON.stringify(metadata), created_at: "2026-12-01 22:00:00",
  updated_at: "2026-12-01 22:00:00", thumbnail: null, fits_url: null, hidden: false, processable: true,
});

// The mean colour of a PNG screenshot's pixels that are not the black letterbox;
// `from`..`to` picks a band of columns, as fractions of the width
function meanColour(png, from = 0, to = 1, chroma = false) {
  // Minimal PNG reader: 8-bit RGB or RGBA, no interlace (what Chromium writes)
  let at = 8;
  let width = 0, height = 0, type = 0;
  const idat = [];
  while (at < png.length) {
    const length = png.readUInt32BE(at);
    const kind = png.toString("ascii", at + 4, at + 8);
    const data = png.subarray(at + 8, at + 8 + length);
    if (kind === "IHDR") { width = data.readUInt32BE(0); height = data.readUInt32BE(4); type = data[9]; }
    if (kind === "IDAT") idat.push(data);
    at += 12 + length;
  }
  const bpp = type === 6 ? 4 : 3;
  const raw = zlib.inflateSync(Buffer.concat(idat));
  const stride = width * bpp;
  const rows = Buffer.alloc(height * stride);
  for (let y = 0; y < height; y++) {
    const filter = raw[y * (stride + 1)];
    for (let x = 0; x < stride; x++) {
      const v = raw[y * (stride + 1) + 1 + x];
      const a = x >= bpp ? rows[y * stride + x - bpp] : 0;
      const b = y > 0 ? rows[(y - 1) * stride + x] : 0;
      const c = x >= bpp && y > 0 ? rows[(y - 1) * stride + x - bpp] : 0;
      let predicted = 0;
      if (filter === 1) predicted = a;
      else if (filter === 2) predicted = b;
      else if (filter === 3) predicted = (a + b) >> 1;
      else if (filter === 4) {
        const p = a + b - c;
        const pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c);
        predicted = pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
      }
      rows[y * stride + x] = (v + predicted) & 255;
    }
  }
  const x0 = Math.round(from * width), x1 = Math.round(to * width);
  if (chroma) {
    // How far apart a pixel's channels are, averaged: what saturation moves
    // and the mean colour hardly shows
    let spread = 0;
    for (let y = 0; y < height; y++) {
      for (let x = x0; x < x1; x++) {
        const px = rows.subarray((y * width + x) * bpp, (y * width + x) * bpp + 3);
        spread += Math.max(px[0], px[1], px[2]) - Math.min(px[0], px[1], px[2]);
      }
    }
    return spread / ((x1 - x0) * height);
  }
  const sum = [0, 0, 0];
  for (let y = 0; y < height; y++) {
    for (let x = x0; x < x1; x++) for (let c = 0; c < 3; c++) sum[c] += rows[(y * width + x) * bpp + c];
  }
  return sum.map((s) => s / ((x1 - x0) * height));
}

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok });
  console.log(`${ok ? "ok  " : "FAIL"} ${name}${detail ? "  — " + detail : ""}`);
};
const close = (a, b, tolerance) => a.every((v, i) => Math.abs(v - b[i]) <= tolerance);
const fmt = (c) => c.map((v) => v.toFixed(1)).join(",");

(async () => {
  const lib = path.join(__dirname, "../node_modules/stretchinator/dist");
  const { computeMtfSolution, solutionToStretches, solverInput, parseDisplayPayload } = await import(path.join(lib, "index.js"));
  const { renderPixel } = await import(path.join(lib, "gl/index.js"));

  const planes = frame();
  const built = payload(planes);
  const parsed = parseDisplayPayload(built.bytes.buffer.slice(built.bytes.byteOffset, built.bytes.byteOffset + built.bytes.byteLength));

  // What the picture's mean colour should be, from the reference renderer
  const reference = (view) => {
    const sum = [0, 0, 0];
    for (let i = 0; i < W * H; i++) {
      const px = renderPixel({
        channels: view.channels.map((ch, c) => ({ x: planes[c][i], color: ch.color, stretch: ch, curve: ch.curve })),
        master: view.master, saturation: view.saturation, greenRemoval: view.greenRemoval,
      });
      for (let c = 0; c < 3; c++) sum[c] += px[c] * 255;
    }
    return sum.map((s) => s / (W * H));
  };
  const identity = [[0, 0], [1, 1]];
  const linkedView = (bg, sigma) => {
    const stretches = solutionToStretches(computeMtfSolution(solverInput(parsed), bg, sigma), 3);
    return {
      channels: ["R", "G", "B"].map((id, c) => ({ id, color: [0, 1, 2].map((k) => (k === c ? 1 : 0)), ...stretches[c], curve: identity })),
      master: identity, saturation: 1.25, greenRemoval: 0.5,
    };
  };

  const browser = await chromium.launch();
  const context = await browser.newContext({ viewport: { width: 1400, height: 1300 } });
  const page = await context.newPage();
  const pageErrors = [];
  page.on("pageerror", (error) => pageErrors.push(String(error)));
  let metadata = {};
  // When set, the next Apply is answered 422 `invalid_recipe` with this
  let refusal = null;
  const posted = [];
  const payloadQueries = [];
  await context.route("**/*", (route) => {
    const url = new URL(route.request().url());
    if (url.hostname !== "127.0.0.1") return route.abort();
    const p = url.pathname;
    const send = (body, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (p === "/api/me") return send({ id: "u1", email: "t@example.org", role: "owner" });
    if (p === "/healthz") return send({ version: "test" });
    if (p === "/api/images/img-1") return send(image(metadata));
    if (p === "/api/images/img-1/stretch-data") {
      payloadQueries.push(url.search);
      return route.fulfill({ status: 200, contentType: "application/octet-stream", body: built.bytes });
    }
    if (p === "/api/images/img-1/process") {
      posted.push(route.request().postDataJSON());
      if (refusal) {
        const answer = refusal;
        refusal = null;
        return send({ error: "invalid_recipe", ...answer }, 422);
      }
      return send({ success: true, recipe: {} });
    }
    if (p.startsWith("/api/")) return send(route.request().method() === "GET" ? [] : {});
    return route.continue();
  });

  // The web editor sends the run as a recipe. The checks below were written
  // against the numbers it used to send, so read those back out of the
  // recipe: what the stretch, its colour steps, the gradient switch and
  // contrast say
  const flat = (recipe) => {
    const on = (op) => recipe.steps.find((s) => s.op === op && s.enabled !== false);
    const out = { stretchMethod: "mtf" };
    const view = on("view");
    const stretch = on("stretch");
    if (view) {
      out.view = view.view;
      out.bgPercent = view.view.background;
      out.sigma = view.sigma;
      out.greenRemoval = view.view.greenRemoval;
      out.saturation = view.view.saturation;
    } else if (stretch) {
      out.bgPercent = stretch.algorithm.bgPercent;
      out.sigma = stretch.algorithm.sigma;
      out.greenRemoval = on("greenRemoval") ? on("greenRemoval").amount : 0;
      out.saturation = on("saturation") ? on("saturation").amount : 1;
    }
    const gradient = recipe.steps.find((s) => s.op === "gradient");
    if (gradient && gradient.enabled === false) out.backgroundRemoval = false;
    if (on("contrast")) out.contrast = on("contrast").amount;
    return out;
  };

  const open = async () => {
    await page.goto(`${BASE}/app/i/img-1`);
    await page.getByRole("button", { name: "Stretch" }).click();
    await page.waitForSelector("canvas");
    await page.waitForTimeout(400);
  };
  const colour = async () => meanColour(await page.locator("canvas").screenshot());
  const apply = async () => {
    const before = posted.length;
    await page.getByRole("button", { name: "Apply" }).click();
    await page.waitForFunction(() => !document.querySelector("canvas"));
    if (posted.length === before) return null;
    const raw = posted[posted.length - 1];
    return raw.recipe ? { ...flat(raw.recipe), recipe: raw.recipe, raw } : raw;
  };
  const shot = async (name) => SHOTS && page.screenshot({ path: path.join(SHOTS, `${name}.png`) });

  // --- the plain linked stretch
  await open();
  const defaults = linkedView(0.15, 3);
  const drawn = await colour();
  check("the picture is the reference renderer's for the default linked stretch", close(drawn, reference(defaults), 1.5), `${fmt(drawn)} vs ${fmt(reference(defaults))}`);
  check("no page errors", pageErrors.length === 0, pageErrors.join(" | "));
  await shot("1-linked");
  let body = await apply();
  check("Apply of a linked stretch without curves sends the four sliders and no view",
    !!body && body.stretchMethod === "mtf" && body.bgPercent === 0.15 && body.sigma === 3 && body.greenRemoval === 0.5 && body.saturation === 1.25 && !("view" in body && body.view),
    JSON.stringify(body));

  // --- a master curve
  await open();
  const box = await page.locator("svg:has(circle)").last().boundingBox();
  // Click above the diagonal at the middle: a new point that brightens midtones
  await page.mouse.click(box.x + box.width * 0.5, box.y + box.height * 0.25);
  await page.waitForTimeout(300);
  const curved = await colour();
  check("a master curve changes the picture", !close(curved, drawn, 3), `${fmt(curved)} vs ${fmt(drawn)}`);
  await shot("2-master-curve");
  body = await apply();
  const sentMaster = body && body.view && body.view.master;
  check("Apply then sends the view: linked, with the curve",
    !!sentMaster && body.view.linked === true && sentMaster.length === 3 && body.view.background === 0.15 && body.view.channels.length === 3 && body.view.channels.every((c) => c.auto === false),
    JSON.stringify(body && body.view && { linked: body.view.linked, master: body.view.master }));
  if (sentMaster) {
    const expected = reference({ ...defaults, master: sentMaster });
    check("and the picture was the reference renderer's for that view", close(curved, expected, 1.5), `${fmt(curved)} vs ${fmt(expected)}`);
  }

  // --- per channel
  await open();
  await page.getByRole("button", { name: "Per channel" }).click();
  await page.waitForTimeout(300);
  const unlinked = await colour();
  check("switching to per channel does not move the picture", close(unlinked, drawn, 0.5), `${fmt(unlinked)} vs ${fmt(drawn)}`);
  const thumb = page.getByRole("slider").first();
  await thumb.focus();
  for (let i = 0; i < 30; i++) await page.keyboard.press("ArrowRight");
  await page.waitForTimeout(300);
  const redCut = await colour();
  check("raising the red black point darkens red and leaves green and blue", redCut[0] < unlinked[0] - 3 && Math.abs(redCut[2] - unlinked[2]) < 6, `${fmt(redCut)} vs ${fmt(unlinked)}`);
  await shot("3-per-channel");
  body = await apply();
  const sent = body && body.view;
  check("Apply sends a per-channel view with red's own black point",
    !!sent && sent.linked === false && sent.channels[0].black > sent.channels[1].black && sent.channels[1].black === defaults.channels[1].black,
    JSON.stringify(sent && sent.channels.map((c) => [c.id, c.black])));
  if (sent) {
    const expected = reference({ ...sent });
    check("and the picture was the reference renderer's for that view", close(redCut, expected, 1.5), `${fmt(redCut)} vs ${fmt(expected)}`);
  }

  // --- reopening on a stored view
  if (sent) {
    const withCurve = { ...sent, channels: sent.channels.map((c) => (c.id === "G" ? { ...c, curve: [[0, 0], [0.5, 0.3], [1, 1]] } : c)) };
    metadata = { processing: { engine: "processinator-native", processed_at: "2026-12-18T20:00:00Z", recipe: {
      version: 1, autocrop: true, linkedNormalization: false,
      steps: [{ op: "gradient", order: 2, sigma: 2.5 }, { op: "view", view: withCurve, sigma: 3, shadowRule: "quietest" }],
    } } };
    await open();
    const reopened = await colour();
    const expected = reference(withCurve);
    check("the editor reopens on the stored view", close(reopened, expected, 1.5), `${fmt(reopened)} vs ${fmt(expected)}`);
    const text = await page.locator("body").innerText();
    check("and says so", text.includes("Opened on this image's last stretch") && !text.includes("doesn't show"));
    const perChannel = await page.getByRole("button", { name: "Per channel" }).getAttribute("aria-pressed");
    check("in per-channel mode", perChannel === "true");
    await shot("4-reopened");
    body = await apply();
    check("and Apply sends that view back unchanged", !!body && JSON.stringify(body.view) === JSON.stringify(withCurve), JSON.stringify(body && body.view).slice(0, 200));
  }

  // --- the gradient switch
  metadata = {};
  await open();
  payloadQueries.length = 0;
  const gradientSwitch = page.getByRole("switch", { name: "Remove background gradient" });
  check("the gradient switch opens on", (await gradientSwitch.getAttribute("aria-checked")) === "true");
  await gradientSwitch.click();
  await page.waitForSelector("canvas");
  await page.waitForTimeout(400);
  check("switching it off fetches the payload again, without the gradient step",
    payloadQueries.length === 1 && payloadQueries[0].includes("gradient=0"), JSON.stringify(payloadQueries));
  body = await apply();
  check("and Apply then says backgroundRemoval: false", !!body && body.backgroundRemoval === false, JSON.stringify(body));
  // Stored that way, it opens that way
  metadata = { processing: { engine: "processinator-native", processed_at: "2026-12-19T20:00:00Z", recipe: {
    version: 1, autocrop: true, linkedNormalization: false,
    steps: [
      { op: "gradient", order: 2, sigma: 2.5, enabled: false },
      { op: "stretch", algorithm: { method: "mtf", bgPercent: 0.15, sigma: 3, linked: true }, shadowRule: "quietest" },
    ],
  } } };
  payloadQueries.length = 0;
  await open();
  check("a run stored with the gradient step off opens with the switch off and asks for that payload",
    // (the dev server's StrictMode mounts twice, so the payload is fetched twice)
    (await gradientSwitch.getAttribute("aria-checked")) === "false" && payloadQueries.length >= 1 && payloadQueries.every((q) => q.includes("gradient=0")),
    JSON.stringify(payloadQueries));
  const reopenedText = await page.locator("body").innerText();
  check("and the editor says it shows that run in full", !reopenedText.includes("doesn't show"));
  await shot("5-gradient-off");

  // --- contrast
  // What contrast should do to the picture: the reference renderer again,
  // around the mean of the picture it drew without contrast
  // (The mean colour of the whole picture hardly moves under contrast, which
  // works around the mean; the left and right thirds do, because the frame
  // has a gradient across it.)
  const referenceWithContrast = (view, amount, from, to) => {
    const pixel = (i, contrast) => renderPixel({
      channels: view.channels.map((ch, c) => ({ x: planes[c][i], color: ch.color, stretch: ch, curve: ch.curve })),
      master: view.master, saturation: view.saturation, greenRemoval: view.greenRemoval, contrast,
    });
    let total = 0;
    for (let i = 0; i < W * H; i++) { const px = pixel(i); total += px[0] + px[1] + px[2]; }
    const mean = total / (W * H * 3);
    const sum = [0, 0, 0];
    const x0 = Math.round(from * W), x1 = Math.round(to * W);
    for (let y = 0; y < H; y++) {
      for (let x = x0; x < x1; x++) {
        const px = pixel(y * W + x, amount > 1 ? { amount, mean } : undefined);
        for (let c = 0; c < 3; c++) sum[c] += px[c] * 255;
      }
    }
    return sum.map((v) => v / ((x1 - x0) * H));
  };
  const thirds = async () => {
    const png = await page.locator("canvas").screenshot();
    return [meanColour(png, 0, 1 / 3), meanColour(png, 2 / 3, 1)];
  };
  const wantedThirds = (amount) => [referenceWithContrast(defaults, amount, 0, 1 / 3), referenceWithContrast(defaults, amount, 2 / 3, 1)];
  const sameThirds = (got, want) => close(got[0], want[0], 1.5) && close(got[1], want[1], 1.5);
  const fmtThirds = (t) => `left ${fmt(t[0])} right ${fmt(t[1])}`;
  const gap = (t) => (t[1][0] + t[1][1] + t[1][2] - t[0][0] - t[0][1] - t[0][2]) / 3;
  metadata = {};
  await open();
  const beforeContrast = await thirds();
  check("without contrast the two thirds are the reference renderer's", sameThirds(beforeContrast, wantedThirds(1)), `${fmtThirds(beforeContrast)} vs ${fmtThirds(wantedThirds(1))}`);
  const bodyText = async () => page.locator("body").innerText();
  check("contrast opens off", (await bodyText()).includes("Contrast off"));
  const contrastThumb = page.locator('[aria-label="Contrast"] [role="slider"]');
  await contrastThumb.focus();
  for (let i = 0; i < 12; i++) await page.keyboard.press("ArrowRight");
  await page.waitForTimeout(300);
  check("the slider reads 1.60", (await bodyText()).includes("Contrast 1.60"));
  const contrasted = await thirds();
  const expectedContrast = wantedThirds(1.6);
  check("contrast widens the difference between the dark and the bright side", gap(contrasted) > gap(beforeContrast) * 1.3, `${gap(contrasted).toFixed(1)} vs ${gap(beforeContrast).toFixed(1)}`);
  check("and the picture is the reference renderer's with contrast around its mean", sameThirds(contrasted, expectedContrast), `${fmtThirds(contrasted)} vs ${fmtThirds(expectedContrast)}`);
  await shot("6-contrast");
  body = await apply();
  check("Apply sends the contrast, and still no view", !!body && Math.abs(body.contrast - 1.6) < 1e-9 && !body.view, JSON.stringify(body));
  // Stored as the last step, it opens there
  metadata = { processing: { engine: "processinator-native", processed_at: "2026-12-19T21:00:00Z", recipe: {
    version: 1, autocrop: true, linkedNormalization: false,
    steps: [
      { op: "gradient", order: 2, sigma: 2.5 },
      { op: "stretch", algorithm: { method: "mtf", bgPercent: 0.15, sigma: 3, linked: true }, shadowRule: "quietest" },
      { op: "greenRemoval", amount: 0.5 },
      { op: "saturation", amount: 1.25 },
      { op: "contrast", amount: 1.6 },
    ],
  } } };
  await open();
  const reopenedContrast = await bodyText();
  check("a run stored with a contrast step opens with the slider there", reopenedContrast.includes("Contrast 1.60"));
  check("and the editor says it shows that run in full", !reopenedContrast.includes("doesn't show"));
  const reopenedPicture = await thirds();
  check("and draws it", sameThirds(reopenedPicture, expectedContrast), `${fmtThirds(reopenedPicture)} vs ${fmtThirds(expectedContrast)}`);
  // "Use defaults" turns it off again
  await page.getByRole("button", { name: /defaults/i }).click();
  await page.waitForTimeout(300);
  check("Use defaults turns contrast off", (await bodyText()).includes("Contrast off"));
  body = await apply();
  check("and Apply then sends no contrast", !!body && !("contrast" in body), JSON.stringify(body));

  // --- the step list
  const ops = (recipe) => recipe.steps.map((s) => (s.enabled === false ? `${s.op}(off)` : s.op));
  metadata = {};
  await open();
  const steps = page.getByRole("region", { name: "Steps" });
  const listed = async () => steps.locator("li").evaluateAll((items) => items.map((li) => li.getAttribute("data-step")));
  check("a fresh editor lists its own steps", JSON.stringify(await listed()) === JSON.stringify(["gradient", "stretch", "greenRemoval", "saturation"]), JSON.stringify(await listed()));
  check("and none is marked as missing from the preview", !(await steps.innerText()).includes("not in the preview"));
  body = await apply();
  check("Apply sends a recipe and nothing else", !!body && !!body.raw && Object.keys(body.raw).join() === "recipe", JSON.stringify(body && Object.keys(body.raw || body)));
  check("the editor's own recipe: gradient, linked stretch, green removal, saturation",
    !!body && JSON.stringify(ops(body.recipe)) === JSON.stringify(["gradient", "stretch", "greenRemoval", "saturation"]) && body.recipe.name === "Live stretch" && body.recipe.autocrop === true,
    JSON.stringify(body && body.recipe).slice(0, 300));
  // A stored recipe with steps the editor has no control for
  const carried = {
    version: 1, name: "Mine", autocrop: true, linkedNormalization: false,
    steps: [
      { op: "gradient", order: 3, sigma: 2, enabled: true },
      { op: "colorCalibrate", enabled: true },
      { op: "stretch", algorithm: { method: "mtf", bgPercent: 0.15, sigma: 3, linked: true }, shadowRule: "quietest", enabled: true },
      { op: "greenRemoval", amount: 0.5, enabled: true },
      { op: "saturation", amount: 1.25, enabled: true },
      { op: "denoise", scales: 5, threshold: 3, mode: "hard", enabled: true },
      { op: "starReduction", threshold: 0.8, enabled: false },
    ],
  };
  metadata = { processing: { engine: "processinator-native", processed_at: "2026-12-19T22:00:00Z", recipe: carried } };
  await open();
  check("a stored recipe opens with every step listed", JSON.stringify(await listed()) === JSON.stringify(carried.steps.map((s) => s.op)), JSON.stringify(await listed()));
  const marks = await steps.locator("li").evaluateAll((items) => items.filter((li) => li.innerText.includes("not in the preview")).map((li) => li.getAttribute("data-step")));
  check("the steps the canvas does not draw say so, the switched-off one does not", JSON.stringify(marks) === JSON.stringify(["denoise"]), JSON.stringify(marks));
  check("and the editor no longer says that run had steps it doesn't show", !(await bodyText()).includes("doesn't show"));
  await shot("7-step-list");
  body = await apply();
  check("Apply without touching anything sends that recipe back", !!body && JSON.stringify(body.recipe) === JSON.stringify(carried), JSON.stringify(body && body.recipe).slice(0, 400));
  // A slider changes its own step and leaves the carried ones
  await open();
  await contrastThumb.focus();
  for (let i = 0; i < 4; i++) await page.keyboard.press("ArrowRight");
  await page.waitForTimeout(200);
  check("moving a slider adds its step to the list, before the carried ones", JSON.stringify(await listed()) === JSON.stringify(["gradient", "colorCalibrate", "stretch", "greenRemoval", "saturation", "contrast", "denoise", "starReduction"]), JSON.stringify(await listed()));
  body = await apply();
  check("and to the recipe", !!body && JSON.stringify(ops(body.recipe)) === JSON.stringify(["gradient", "colorCalibrate", "stretch", "greenRemoval", "saturation", "contrast", "denoise", "starReduction(off)"]) && Math.abs(body.contrast - 1.2) < 1e-9, JSON.stringify(body && ops(body.recipe)));
  // --- editing the list
  const marked = async () => steps.locator("li").evaluateAll((items) => items.filter((li) => li.innerText.includes("not in the preview")).map((li) => li.getAttribute("data-step")));
  await open();
  await steps.getByLabel("Noise reduction on").click();
  check("switching a carried step off leaves it listed, unmarked", JSON.stringify(await marked()) === JSON.stringify([]), JSON.stringify(await marked()));
  body = await apply();
  check("and Apply sends it switched off, numbers kept",
    !!body && JSON.stringify(body.recipe.steps[5]) === JSON.stringify({ ...carried.steps[5], enabled: false }) && body.recipe.steps.length === 7,
    JSON.stringify(body && body.recipe.steps[5]));

  await open();
  await steps.getByLabel("Add a step").selectOption("contrast");
  check("an added step goes last, and after steps the canvas does not draw it is not drawn either",
    JSON.stringify(await listed()) === JSON.stringify(["gradient", "colorCalibrate", "stretch", "greenRemoval", "saturation", "denoise", "starReduction", "contrast"])
      && JSON.stringify(await marked()) === JSON.stringify(["denoise", "contrast"]),
    `${JSON.stringify(await listed())} ${JSON.stringify(await marked())}`);
  check("it has a field for its number", (await steps.getByLabel("Contrast: amount").inputValue()) === "1.2");
  await steps.getByLabel("Move Contrast up").click();
  await steps.getByLabel("Move Contrast up").click();
  await page.waitForTimeout(200);
  check("moved up to where the slider puts contrast, it is the slider's: drawn, and the slider reads it",
    JSON.stringify(await listed()) === JSON.stringify(["gradient", "colorCalibrate", "stretch", "greenRemoval", "saturation", "contrast", "denoise", "starReduction"])
      && JSON.stringify(await marked()) === JSON.stringify(["denoise"])
      && (await bodyText()).includes("Contrast 1.20") && (await steps.getByLabel("Contrast: amount").count()) === 0,
    `${JSON.stringify(await listed())} ${JSON.stringify(await marked())}`);
  const colourfulness = async () => meanColour(await page.locator("canvas").screenshot(), 0, 1, true);
  const withSaturation = await colourfulness();
  await steps.getByLabel("Move Contrast up").click();
  await page.waitForTimeout(200);
  check("moved above saturation, contrast is still drawn and the saturation after it is not",
    JSON.stringify(await listed()) === JSON.stringify(["gradient", "colorCalibrate", "stretch", "greenRemoval", "contrast", "saturation", "denoise", "starReduction"])
      && JSON.stringify(await marked()) === JSON.stringify(["saturation", "denoise"]),
    `${JSON.stringify(await listed())} ${JSON.stringify(await marked())}`);
  const withoutSaturation = await colourfulness();
  check("the saturation slider went to 1 and the picture is less colourful, as 1.25 to 1 makes it", (await bodyText()).includes("Saturation 1.00") && withoutSaturation < withSaturation * 0.9,
    `channel spread ${withoutSaturation.toFixed(2)} vs ${withSaturation.toFixed(2)} with saturation`);
  await shot("8-step-list-edited");
  body = await apply();
  check("Apply sends the steps in the listed order, saturation with the number it had",
    !!body && JSON.stringify(ops(body.recipe)) === JSON.stringify(["gradient", "colorCalibrate", "stretch", "greenRemoval", "contrast", "saturation", "denoise", "starReduction(off)"])
      && body.recipe.steps[4].amount === 1.2 && body.recipe.steps[5].amount === 1.25,
    JSON.stringify(body && body.recipe.steps.slice(3, 6)));

  await open();
  const scales = steps.getByLabel("Noise reduction: scales");
  await scales.fill("12");
  check("a number out of range is marked in its field", (await scales.getAttribute("aria-invalid")) === "true" && (await steps.innerText()).includes("1 to 8"));
  await scales.fill("6");
  check("one in range is taken", (await scales.getAttribute("aria-invalid")) === "false");
  await steps.getByLabel("Remove Star reduction").click();
  body = await apply();
  check("Apply sends the number that was accepted, and not the removed step",
    !!body && body.recipe.steps[5].scales === 6 && JSON.stringify(ops(body.recipe)) === JSON.stringify(["gradient", "colorCalibrate", "stretch", "greenRemoval", "saturation", "denoise"]),
    JSON.stringify(body && ops(body.recipe)));

  // The route refuses the recipe: nothing is applied, the editor stays
  await open();
  refusal = { step: 5, message: "step 5 (denoise): threshold is not usable here" };
  const sentBefore = posted.length;
  await page.getByRole("button", { name: "Apply" }).click();
  await page.waitForSelector('li[data-fault="true"]');
  check("a refused recipe leaves the editor open", posted.length === sentBefore + 1 && (await page.locator("canvas").count()) === 1);
  check("and marks the step at fault with what the route said",
    (await steps.locator('li[data-fault="true"]').getAttribute("data-step")) === "denoise" && (await steps.innerText()).includes("threshold is not usable here"),
    await steps.innerText());
  await steps.getByLabel("Noise reduction on").click();
  await page.waitForTimeout(200);
  check("the mark goes once the recipe is another one", (await steps.locator('li[data-fault="true"]').count()) === 0);
  body = await apply();
  check("and Apply then goes through", !!body && JSON.stringify(ops(body.recipe)).includes("denoise(off)"), JSON.stringify(body && ops(body.recipe)));

  // --- the colour calibration switch
  metadata = {};
  await open();
  const calibrationSwitch = page.getByRole("switch", { name: "Colour calibration" });
  check("the calibration switch opens off in a fresh editor", (await calibrationSwitch.getAttribute("aria-checked")) === "false");
  payloadQueries.length = 0;
  await calibrationSwitch.click();
  await page.waitForSelector("canvas");
  await page.waitForTimeout(400);
  check("switching it on fetches the payload again, with calibration",
    payloadQueries.length === 1 && payloadQueries[0].includes("calibrate=1") && !payloadQueries[0].includes("gradient=0"), JSON.stringify(payloadQueries));
  check("the step is listed after gradient removal, as drawn",
    JSON.stringify(await listed()) === JSON.stringify(["gradient", "colorCalibrate", "stretch", "greenRemoval", "saturation"]) && JSON.stringify(await marked()) === JSON.stringify([]),
    `${JSON.stringify(await listed())} ${JSON.stringify(await marked())}`);
  body = await apply();
  check("and Apply sends it in the recipe",
    !!body && JSON.stringify(ops(body.recipe)) === JSON.stringify(["gradient", "colorCalibrate", "stretch", "greenRemoval", "saturation"]),
    JSON.stringify(body && ops(body.recipe)));
  // A run stored with calibration opens with the switch on and that payload
  metadata = { processing: { engine: "processinator-native", processed_at: "2026-12-19T22:00:00Z", recipe: carried } };
  payloadQueries.length = 0;
  await open();
  check("a run stored with calibration opens with the switch on and asks for that payload",
    (await calibrationSwitch.getAttribute("aria-checked")) === "true" && payloadQueries.length >= 1 && payloadQueries.every((q) => q.includes("calibrate=1")),
    JSON.stringify(payloadQueries));
  payloadQueries.length = 0;
  await steps.getByLabel("Colour calibration on").click();
  await page.waitForSelector("canvas");
  await page.waitForTimeout(400);
  check("its row in the list is the same switch: off there fetches the payload without it",
    (await calibrationSwitch.getAttribute("aria-checked")) === "false" && payloadQueries.length === 1 && !payloadQueries[0].includes("calibrate"),
    JSON.stringify(payloadQueries));
  body = await apply();
  check("and Apply keeps the step, switched off",
    !!body && JSON.stringify(body.recipe.steps[1]) === JSON.stringify({ op: "colorCalibrate", enabled: false }),
    JSON.stringify(body && body.recipe.steps[1]));

  // "Use defaults" is the editor's own recipe again
  await open();
  await page.getByRole("button", { name: /defaults/i }).click();
  await page.waitForTimeout(300);
  check("Use defaults drops the carried steps", JSON.stringify(await listed()) === JSON.stringify(["gradient", "stretch", "greenRemoval", "saturation"]), JSON.stringify(await listed()));

  check("no page errors at the end", pageErrors.length === 0, pageErrors.join(" | "));
  await browser.close();
  const failed = results.filter((r) => !r.ok);
  console.log(`\n${results.length - failed.length}/${results.length} passed`);
  process.exit(failed.length ? 1 : 0);
})().catch((error) => {
  console.error(error);
  process.exit(2);
});
