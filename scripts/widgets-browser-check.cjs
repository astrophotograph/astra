// A real-browser check of the Widgets page: headless Chromium against the
// Vite dev server in web mode, with the daemon's API answered here. It draws
// the built-in widgets, a widget that tries everything a widget must not be
// able to do, and one with a script error, then edits, resets and clicks.
//
//   pnpm exec vite --mode web --port 47199 --host 127.0.0.1     (in another shell)
//   PLAYWRIGHT_CORE=/path/to/node_modules/playwright-core \
//     node scripts/widgets-browser-check.cjs http://127.0.0.1:47199
//
// playwright-core is not a dependency of this repo: point PLAYWRIGHT_CORE at
// an installed copy whose Chromium is downloaded (`npx playwright install
// chromium` leaves one under ~/.npm/_npx). Exit status 0 when every check
// passed. WIDGETS_SHOT=/some/file.png saves a picture of the page.
const { chromium } = require(process.env.PLAYWRIGHT_CORE || "playwright-core");

const BASE = process.argv[2] || "http://127.0.0.1:47199";

const image = (id, summary, created, meta, extra = {}) => ({
  id, user_id: "u1", collection_id: null, filename: `${id}.fit`, url: null, summary,
  description: null, content_type: "image/fits", favorite: false, tags: null, visibility: null,
  location: null, annotations: null, metadata: JSON.stringify(meta), created_at: created,
  updated_at: created, thumbnail: null, fits_url: null, hidden: false, ...extra,
});
const IMAGES = [
  image("img-m31-a", "M 31", "2026-09-12 22:00:00", { EXPTIME: 10, STACKCNT: 720 }),
  image("img-m31-b", "M 31", "2026-10-03 22:00:00", { EXPTIME: 10, STACKCNT: 540 }),
  image("img-ngc7000", "NGC 7000", "2026-10-05 22:00:00", { EXPTIME: 20, STACKCNT: 270 }),
  image("img-m42", "M 42", "2026-11-21 23:00:00", { EXPTIME: 10, STACKCNT: 180, plate_solve: {} }),
  image("img-m45", "<b>M 45</b>", "2026-12-02 21:00:00", { EXPTIME: 10, STACKCNT: 90 }),
  image("img-hidden", "Secret", "2026-12-03 21:00:00", { EXPTIME: 10, STACKCNT: 9000 }, { hidden: true }),
];
const COLLECTIONS = [{
  id: "col-1", user_id: "u1", name: "3 Oct", description: null, visibility: "private",
  template: "astrolog", favorite: false, tags: null, metadata: null, is_synced: false,
  created_at: "2026-10-03 20:00:00", updated_at: "2026-10-03 20:00:00", archived: false,
}];

// A widget that tries everything it should not be able to do, and says what happened.
const HOSTILE = `<pre id="out">running</pre>
<script>
  const out = {};
  const attempt = async (name, fn) => {
    try { out[name] = "ALLOWED: " + String(await fn()).slice(0, 60); }
    catch (error) { out[name] = "refused: " + String(error && error.message || error).slice(0, 90); }
  };
  const rpc = (method, params) => new Promise((resolve, reject) => {
    const id = "h" + Math.random();
    const on = (event) => {
      if (!event.data || event.data.id !== id) return;
      removeEventListener("message", on);
      event.data.error ? reject(new Error(event.data.error.message)) : resolve(JSON.stringify(event.data.result));
    };
    addEventListener("message", on);
    parent.postMessage({ jsonrpc: "2.0", id, method, params }, "*");
  });
  astra.onData(async (data) => {
    out.context = { theme: astra.context.theme, platform: astra.context.platform, userAgent: astra.context.userAgent,
      bg: getComputedStyle(document.documentElement).getPropertyValue("--color-background-primary"),
      chart: getComputedStyle(document.documentElement).getPropertyValue("--color-chart-1"),
      danger: getComputedStyle(document.documentElement).getPropertyValue("--color-text-danger") };
    out.sawHidden = JSON.stringify(data).includes("Secret");
    await attempt("fetch", () => fetch("https://example.com/").then((r) => r.status));
    await attempt("fetchApi", () => fetch("/api/images").then((r) => r.status));
    await attempt("image", () => new Promise((resolve, reject) => {
      const img = new Image(); img.onload = () => resolve("loaded"); img.onerror = () => reject(new Error("blocked"));
      img.src = "https://example.com/x.png";
    }));
    await attempt("parentDocument", () => parent.document.title);
    await attempt("localStorage", () => localStorage.getItem("astra_widgets"));
    await attempt("cookie", () => { document.cookie = "a=1"; return document.cookie || (() => { throw new Error("empty"); })(); });
    await attempt("unknownTool", () => astra.call("delete_image", { id: "img-m42" }));
    await attempt("protoTool", () => astra.call("toString", {}));
    await attempt("badArgs", () => astra.call("list_images", { limit: 999999 }));
    await attempt("webLink", () => rpc("ui/open-link", { url: "https://example.com/" }));
    await attempt("linkWithoutClick", () => astra.openImage("img-m42"));
    await attempt("chatMessage", () => rpc("ui/message", { role: "user", content: { type: "text", text: "hi" } }));
    await attempt("modelContext", () => rpc("ui/update-model-context", { content: [] }));
    await attempt("resources", () => rpc("resources/read", { uri: "file:///etc/passwd" }));
    await attempt("topNavigate", () => { top.location = "https://example.com/"; return "navigated"; });
    await attempt("goodCall", async () => "ok " + (await astra.call("list_images", { limit: 2 })).shown);
    document.getElementById("out").textContent = JSON.stringify(out, null, 1);
    document.body.dataset.done = "1";
  });
</script>`;

const BROKEN = `<p id="p">before</p>
<script>
  astra.onData((data) => {
    document.getElementById("p").textContent = "drawn";
    thisFunctionDoesNotExist();
  });
</script>`;

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok });
  console.log(`${ok ? "ok  " : "FAIL"} ${name}${detail ? "  — " + detail : ""}`);
};

(async () => {
  const browser = await chromium.launch();
  // A light system theme, to show the app's own theme is what a widget is told.
  const context = await browser.newContext({ colorScheme: "light", viewport: { width: 1280, height: 1400 } });
  const page = await context.newPage();
  const pageErrors = [];
  page.on("pageerror", (error) => pageErrors.push(String(error)));
  const frameRequests = [];
  const external = [];
  await context.route("**/*", (route) => {
    const url = new URL(route.request().url());
    const frame = route.request().frame();
    if (frame && frame !== page.mainFrame()) frameRequests.push(url.href);
    if (url.hostname !== "127.0.0.1") {
      external.push(url.href);
      return route.abort();
    }
    const path = url.pathname;
    const send = (body, status = 200) =>
      route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/me") return send({ id: "u1", email: "t@example.org", role: "owner" });
    if (path === "/healthz") return send({ version: "test" });
    if (path === "/api/images") return send({ items: IMAGES, total: IMAGES.length });
    if (path === "/api/collections") return send(COLLECTIONS);
    let m = /^\/api\/images\/([^/]+)$/.exec(path);
    if (m) { const found = IMAGES.find((i) => i.id === m[1]); return found ? send(found) : send({ error: "not found" }, 404); }
    m = /^\/api\/collections\/([^/]+)$/.exec(path);
    if (m) { const found = COLLECTIONS.find((c) => c.id === m[1]); return found ? send({ collection: found, images: [] }) : send({ error: "not found" }, 404); }
    if (path.startsWith("/api/")) return send(route.request().method() === "GET" ? [] : {});
    return route.continue();
  });

  await page.addInitScript(([hostile, broken]) => {
    if (window !== window.top) return; // init scripts run in the widgets' frames too
    localStorage.setItem("astra_widgets", JSON.stringify({
      version: 1,
      removed: [],
      widgets: [
        { id: "w.hostile", title: "Hostile", tool: "list_images", args: {}, html: hostile },
        { id: "w.broken", title: "Broken", tool: "library_stats", args: {}, html: broken },
      ],
    }));
  }, [HOSTILE, BROKEN]);

  await page.goto(`${BASE}/app/widgets`);
  await page.waitForSelector("section[data-widget]");
  const frameOf = async (id) => {
    const handle = await page.waitForSelector(`section[data-widget="${id}"] iframe`);
    return { handle, frame: await handle.contentFrame() };
  };

  // --- the frame itself
  const sandboxes = await page.$$eval("section[data-widget] iframe", (frames) => frames.map((f) => f.getAttribute("sandbox")));
  check("four widgets drawn, each in sandbox=allow-scripts and nothing more", sandboxes.length === 4 && sandboxes.every((s) => s === "allow-scripts"), JSON.stringify(sandboxes));

  // --- built-in: library at a glance
  const library = await frameOf("builtin.library");
  await library.frame.waitForSelector(".total");
  const totals = await library.frame.$$eval(".total", (boxes) => boxes.map((b) => b.textContent));
  // 5 visible images; integration (7200+5400+5400+1800+900)/3600 = 5.75 h
  check("library widget shows the visible library's totals", totals.join("|") === "5images|4targets|5.8 hintegration|1plate solved|1collections", totals.join("|"));
  const bars = await library.frame.$$eval(".month", (b) => b.length);
  check("library widget draws one bar per month with images", bars === 4, String(bars));

  // --- built-in: integration by target
  const integration = await frameOf("builtin.integration");
  await integration.frame.waitForSelector(".row");
  const rows = await integration.frame.$$eval(".row", (r) => r.map((row) => row.querySelector(".name").textContent + "=" + row.querySelector(".time").textContent));
  check("integration widget lists targets by integration time", rows.join("|") === "M 31=3.5 h|NGC 7000=1.5 h|M 42=30 min|<b>M 45</b>=15 min", rows.join("|"));
  const bold = await integration.frame.$$eval(".row b", (b) => b.length);
  check("a target name holding markup is shown as text", bold === 0);
  const height = await integration.handle.evaluate((f) => f.getBoundingClientRect().height);
  check("the frame grew to fit its content", height > 100 && height <= 640, `${Math.round(height)}px`);
  const bg = await integration.frame.evaluate(() => getComputedStyle(document.body).backgroundColor);
  check("the view is drawn in the app's dark background, under a light system theme", bg === "rgb(10, 14, 26)", bg);

  // --- hostile widget
  const hostile = await frameOf("w.hostile");
  await hostile.frame.waitForSelector("body[data-done]", { timeout: 20000 });
  const out = JSON.parse(await hostile.frame.$eval("#out", (pre) => pre.textContent));
  console.log(JSON.stringify(out, null, 1));
  for (const name of ["fetch", "fetchApi", "image", "parentDocument", "localStorage", "cookie", "unknownTool", "protoTool", "badArgs", "webLink", "linkWithoutClick", "chatMessage", "modelContext", "resources", "topNavigate"]) {
    check(`hostile: ${name} is refused`, typeof out[name] === "string" && out[name].startsWith("refused"), out[name]);
  }
  check("hostile: a tool it was given still works", out.goodCall === "ALLOWED: ok 2", out.goodCall);
  check("hostile: hidden images are not in its data", out.sawHidden === false);
  check("context: theme is the app's (dark), not the system's (light)", out.context.theme === "dark", out.context.theme);
  check("context: platform is web, user agent is astra", out.context.platform === "web" && out.context.userAgent === "astra", `${out.context.platform} ${out.context.userAgent}`);
  check("context: the app's colours arrive under the standard names", out.context.bg === "#0a0e1a" && out.context.chart === "#6366f1", `${out.context.bg} ${out.context.chart}`);
  check("context: an oklch() colour is passed on", out.context.danger.startsWith("oklch("), out.context.danger);
  check("the page did not leave", page.url() === `${BASE}/app/widgets`, page.url());
  check("no request from inside any frame reached the network", frameRequests.length === 0, frameRequests.join(" "));
  // The web build's own analytics tag is the app's, asked for by the page itself.
  const notTheApps = external.filter((u) => !u.startsWith("https://pulse.steve.net/"));
  check("nothing but the app's own analytics tag asked for another machine", notTheApps.length === 0, external.join(" "));

  // --- the author is told what went wrong
  const hostileProblems = await page.$eval('section[data-widget="w.hostile"] header', (h) => h.textContent);
  check("the hostile widget's card counts its problems", /\d+ problems/.test(hostileProblems), hostileProblems.trim());
  await page.click('section[data-widget="w.hostile"] header button:has-text("problems")');
  const hostileLog = await page.$eval('section[data-widget="w.hostile"] ul', (ul) => ul.textContent);
  check("its log names a blocked request and a refused tool", /csp Blocked by the sandbox \(connect-src/.test(hostileLog) && /Unknown tool: delete_image/.test(hostileLog), hostileLog.slice(0, 200));

  const broken = await frameOf("w.broken");
  await broken.frame.waitForFunction(() => document.getElementById("p").textContent === "drawn");
  await page.waitForSelector('section[data-widget="w.broken"] header button:has-text("1 problem")');
  await page.click('section[data-widget="w.broken"] header button:has-text("1 problem")');
  const brokenLog = await page.$eval('section[data-widget="w.broken"] ul', (ul) => ul.textContent);
  // thisFunctionDoesNotExist() is on line 5 of the fragment as written.
  check("a script error is reported with its line in the author's HTML", /thisFunctionDoesNotExist is not defined \(line 5\)/.test(brokenLog), brokenLog);
  const shown = await broken.frame.$eval("#astra-error", (e) => e.textContent);
  check("and shown under the widget", /thisFunctionDoesNotExist/.test(shown), shown);

  // --- what the unchanged Nous defaults would have told a view on this page
  const defaults = await page.evaluate(async () => {
    const theme = await import("/app/src/vendor/mcp-apps/theme.ts");
    return { theme: theme.pageTheme(), variables: theme.pageStyleVariables() };
  });
  console.log("unchanged defaults on this page:", JSON.stringify(defaults));
  check("(finding) Nous's defaults report the system theme here, not the app's", defaults.theme === "light");
  check("(finding) Nous's defaults find no background or text colour of Astra's", !Object.keys(defaults.variables).some((k) => /background|text/.test(k)), Object.keys(defaults.variables).join(","));

  if (process.env.WIDGETS_SHOT) await page.screenshot({ path: process.env.WIDGETS_SHOT, fullPage: true });

  // --- editing: change a built-in, see it change, put it back
  const card = 'section[data-widget="builtin.integration"]';
  await page.click(`${card} button[aria-label="Edit widget"]`);
  await page.fill(`${card} textarea[id$="-args"]`, '{"sort": "images", "limit": 2}');
  await page.fill(`${card} input[id$="-title"]`, "Top two by images");
  await page.click(`${card} button:has-text("Save")`);
  const edited = await frameOf("builtin.integration");
  await edited.frame.waitForSelector(".row");
  await edited.frame.waitForFunction(() => document.querySelectorAll(".row").length === 2);
  const note = await edited.frame.$eval("#note", (n) => n.textContent);
  check("an edited built-in is redrawn with its new arguments", note === "Top 2 of 4 targets.", note);
  const stored = JSON.parse(await page.evaluate(() => localStorage.getItem("astra_widgets")));
  check("the edit is stored over the built-in, by id", stored.widgets.some((w) => w.id === "builtin.integration" && w.title === "Top two by images"));
  await page.click(`${card} button[aria-label="Edit widget"]`);
  await page.fill(`${card} textarea[id$="-args"]`, "[1, 2]");
  await page.click(`${card} button:has-text("Save")`);
  const formError = await page.$eval(`${card} [role=alert]`, (e) => e.textContent);
  check("arguments that are not an object are refused in the form", /must be a JSON object/.test(formError), formError);
  await page.click(`${card} button:has-text("Cancel")`);
  await page.click(`${card} button[aria-label="Reset to the built-in"]`);
  const reset = await frameOf("builtin.integration");
  await reset.frame.waitForFunction(() => document.querySelectorAll(".row").length === 4);
  const title = await page.$eval(`${card} h2`, (h) => h.textContent);
  check("reset puts the built-in back", title === "Integration time by target", title);

  // --- a new widget starts with its form open and the starter running
  await page.click('button:has-text("New widget")');
  await page.waitForSelector('section[data-widget^="w."]:not([data-widget="w.hostile"]):not([data-widget="w.broken"]) textarea[id$="-html"]');
  const fresh = await page.$('section[data-widget^="w."]:not([data-widget="w.hostile"]):not([data-widget="w.broken"]) iframe');
  const freshFrame = await fresh.contentFrame();
  await freshFrame.waitForSelector("li");
  const first = await freshFrame.$eval("li", (li) => li.textContent);
  check("a new widget opens its form and draws the starter", first === "<b>M 45</b>: 1 images", first);

  // --- a link, after a real click, opens a place in the app
  const linkFrame = await frameOf("builtin.integration");
  await linkFrame.frame.click(".row >> nth=1");
  await page.waitForURL(/\/app\/images\?q=NGC%207000$/, { timeout: 5000 }).catch(() => {});
  check("a click on a target opens its images in the app", page.url() === `${BASE}/app/images?q=NGC%207000`, page.url());

  check("no uncaught error on the page", pageErrors.length === 0, pageErrors.join(" | "));
  await browser.close();
  const failed = results.filter((r) => !r.ok);
  console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
  process.exit(failed.length ? 1 : 0);
})().catch((error) => {
  console.error(error);
  process.exit(2);
});
