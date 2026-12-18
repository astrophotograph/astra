/**
 * What a link in a widget may open: a place in Astra, never the web.
 *
 * A view asks with `ui/open-link` and a URL. The only ones read here are
 * `astra:image/<id>`, `astra:collection/<id>` and `astra:target/<name>`;
 * anything else is refused with the reason, which the view is told. The
 * frame passes a link on only after a click inside it (`McpAppFrame`), so
 * a view cannot take the reader somewhere on its own.
 */

export type WidgetLink =
  | { kind: "image"; id: string }
  | { kind: "collection"; id: string }
  | { kind: "target"; name: string };

/** Ids are what the database makes: nothing that could be a path. */
const ID = /^[A-Za-z0-9_-]{1,128}$/;

export function parseWidgetLink(url: string): WidgetLink {
  const match = /^astra:(image|collection|target)\/([^/?#]+)$/.exec(url.trim());
  if (!match) {
    throw new Error(
      "A widget's link opens only astra:image/<id>, astra:collection/<id> or astra:target/<name>."
    );
  }
  let value: string;
  try {
    value = decodeURIComponent(match[2]);
  } catch {
    throw new Error("The link is not valid percent-encoding.");
  }
  if (match[1] === "target") {
    const name = value.trim();
    if (!name || name.length > 200) throw new Error("The link names no target.");
    return { kind: "target", name };
  }
  if (!ID.test(value)) throw new Error(`"${value}" is not an id.`);
  return { kind: match[1] as "image" | "collection", id: value };
}

/** Where in the app a link leads. */
export function widgetLinkPath(link: WidgetLink): string {
  if (link.kind === "image") return `/i/${link.id}`;
  if (link.kind === "collection") return `/collections/${link.id}`;
  return `/images?q=${encodeURIComponent(link.name)}`;
}

export interface WidgetLinkTarget {
  imageExists: (id: string) => Promise<boolean>;
  collectionExists: (id: string) => Promise<boolean>;
  navigate: (path: string) => void;
}

/** Open a link, or throw saying why not. What is not there is not opened. */
export async function openWidgetLink(url: string, target: WidgetLinkTarget): Promise<void> {
  const link = parseWidgetLink(url);
  if (link.kind === "image" && !(await target.imageExists(link.id))) {
    throw new Error("No image has that id.");
  }
  if (link.kind === "collection" && !(await target.collectionExists(link.id))) {
    throw new Error("No collection has that id.");
  }
  target.navigate(widgetLinkPath(link));
}
