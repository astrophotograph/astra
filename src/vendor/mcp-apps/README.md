# MCP Apps host (from Nous)

The host half of MCP Apps (SEP-1865): untrusted HTML in a sandboxed iframe,
talking JSON-RPC over `postMessage` to a host that hands it a fixed set of
tools. Astra's widgets are drawn with it (`docs/widgets.md`).

Copied from Nous, `src/plugin-sdk/mcp-apps/`, at commit `c40924fa`
(2026-12-18), with its tests:

| File | Lines | Changed here |
|---|---|---|
| `host.ts` | 315 | +12 −2: `hostInfo` option |
| `log.ts` | 127 | none |
| `theme.ts` | 74 | +10 −6: `sources` parameter; `oklch()`, `oklab()`, `lch()`, `lab()` accepted as colours |
| `McpAppFrame.tsx` | 250 | +35 −5: `hostInfo`, `platform` and `theme` props |
| `host.test.ts`, `log.test.ts`, `McpAppFrame.test.tsx` | 892 | none |

Every change is an optional parameter whose default is what Nous had, so the
tests pass as they were written and the same files would work in Nous. The
aim is that these go back there, or into a package both apps use, and this
copy is deleted.

Do not edit these files for Astra's sake. What is Astra's goes in
`src/widgets/`. `src/widgets/shell.html` is Nous's
`nous-py/nous_mcp/apps/widget_shell.html` with the global renamed to `astra`
and Astra's link helpers; the logger name `nous-host` in it must stay, since
`log.ts` knows the shell's reports by it.
