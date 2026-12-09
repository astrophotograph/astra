/**
 * Server persistence for equipment sets and observer locations (web only).
 *
 * The desktop app keeps these in localStorage. In the browser they live on
 * the daemon (`/api/equipment`, `/api/locations`), scoped to the signed-in
 * user, so they follow the account across browsers. Items are stored whole:
 * PUT upserts by the client-generated id, DELETE removes.
 *
 * Existing localStorage data is imported once per browser: items whose ids
 * the server doesn't have yet are uploaded, then a flag is set. The
 * localStorage copy is left in place, untouched, as a backup.
 */

import { z } from "zod";

export type SettingsKind = "equipment" | "locations";

const itemSchema = z.object({ id: z.string(), name: z.string() }).passthrough();
const listSchema = z.array(itemSchema);

export class SettingsHttpError extends Error {
  readonly status: number;

  constructor(status: number, message: string) {
    super(message);
    this.name = "SettingsHttpError";
    this.status = status;
  }
}

async function request(
  method: string,
  path: string,
  body?: unknown,
): Promise<Response> {
  const init: RequestInit = { method, credentials: "same-origin" };
  if (body !== undefined) {
    init.headers = { "Content-Type": "application/json" };
    init.body = JSON.stringify(body);
  }
  const resp = await fetch(path, init);
  if (!resp.ok && !(method === "DELETE" && resp.status === 404)) {
    let detail = `${resp.status} ${resp.statusText}`;
    try {
      const err = (await resp.json()) as { error?: string };
      if (err.error) detail = `${detail}: ${err.error}`;
    } catch {
      // non-JSON error body
    }
    throw new SettingsHttpError(resp.status, detail);
  }
  return resp;
}

export async function fetchItems<T extends { id: string }>(
  kind: SettingsKind,
): Promise<T[]> {
  const resp = await request("GET", `/api/${kind}`);
  return listSchema.parse(await resp.json()) as unknown as T[];
}

export async function putItem<T extends { id: string }>(
  kind: SettingsKind,
  item: T,
): Promise<void> {
  const { id, ...body } = item;
  await request("PUT", `/api/${kind}/${encodeURIComponent(id)}`, body);
}

export async function deleteItem(
  kind: SettingsKind,
  id: string,
): Promise<void> {
  await request("DELETE", `/api/${kind}/${encodeURIComponent(id)}`);
}

const importFlag = (kind: SettingsKind) => `astra_imported_${kind}_to_server`;

/**
 * Load the server list, importing this browser's localStorage items the
 * first time. Returns the server's list after any import.
 */
export async function loadWithImport<T extends { id: string; name?: string }>(
  kind: SettingsKind,
  legacyItems: () => T[],
): Promise<T[]> {
  const server = await fetchItems<T>(kind);
  if (localStorage.getItem(importFlag(kind))) return server;

  const known = new Set(server.map((item) => item.id));
  const toImport = legacyItems().filter(
    (item) =>
      item.id &&
      !known.has(item.id) &&
      typeof item.name === "string" &&
      item.name.trim(),
  );
  for (const item of toImport) {
    await putItem(kind, item);
  }
  localStorage.setItem(importFlag(kind), new Date().toISOString());
  return toImport.length > 0 ? fetchItems<T>(kind) : server;
}
