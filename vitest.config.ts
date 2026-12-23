import { defineConfig } from "vitest/config";
import path from "path";

// Tests have a config of their own: vite.config.ts loads the Cloudflare
// worker plugin outside `--mode web`, which a unit test run has no use for.
export default defineConfig({
  resolve: {
    alias: {
      "@": path.resolve(__dirname, "./src"),
    },
  },
  test: {
    // Pure logic so far: no DOM. A test that needs one says so in its first
    // line with `// @vitest-environment jsdom` (and jsdom must be installed).
    environment: "node",
    // The gallery viewer (`viewer/`) is a package of its own with no test
    // runner; its unit tests run here.
    include: ["src/**/*.test.{ts,tsx}", "viewer/src/**/*.test.ts"],
  },
});
