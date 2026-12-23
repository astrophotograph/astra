// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import { ownerInfo } from "./utils";

function meta(name: string, content: string) {
  const el = document.createElement("meta");
  el.setAttribute("name", name);
  el.setAttribute("content", content);
  document.head.appendChild(el);
}

function at(path: string) {
  window.history.pushState({}, "", path);
}

afterEach(() => {
  document.head.innerHTML = "";
  at("/");
});

describe("ownerInfo", () => {
  it("reads the daemon's meta tags on a user host", () => {
    at("/andromeda-nights");
    meta("astra:owner", "erewhon");
    meta("astra:profile-url", "/");
    expect(ownerInfo()).toEqual({ username: "erewhon", profileUrl: "/" });
  });

  it("reads the daemon's meta tags on the apex", () => {
    at("/@erewhon/andromeda-nights");
    meta("astra:owner", "erewhon");
    meta("astra:profile-url", "/@erewhon/");
    expect(ownerInfo()).toEqual({
      username: "erewhon",
      profileUrl: "/@erewhon/",
    });
  });

  it("prefers the meta tags over the path", () => {
    at("/@someone-else/gallery");
    meta("astra:owner", "erewhon");
    meta("astra:profile-url", "/");
    expect(ownerInfo()).toEqual({ username: "erewhon", profileUrl: "/" });
  });

  it("falls back to a /@user/ path when the tags are absent", () => {
    at("/@erewhon/andromeda-nights/");
    expect(ownerInfo()).toEqual({
      username: "erewhon",
      profileUrl: "/@erewhon/",
    });
  });

  it("falls back to the path when only one tag is present", () => {
    at("/@erewhon/andromeda-nights");
    meta("astra:owner", "mallory");
    expect(ownerInfo()).toEqual({
      username: "erewhon",
      profileUrl: "/@erewhon/",
    });
  });

  it("ignores a profile URL that is not site-relative", () => {
    meta("astra:owner", "erewhon");
    for (const url of [
      "//evil.example/",
      "https://evil.example/",
      "javascript:alert(1)",
      "x",
    ]) {
      document
        .querySelectorAll('meta[name="astra:profile-url"]')
        .forEach((el) => el.remove());
      meta("astra:profile-url", url);
      at("/andromeda-nights");
      expect(ownerInfo(), url).toBeNull();
      at("/@erewhon/andromeda-nights");
      expect(ownerInfo(), url).toEqual({
        username: "erewhon",
        profileUrl: "/@erewhon/",
      });
    }
  });

  it("is null with neither tags nor a /@user/ path", () => {
    at("/andromeda-nights");
    expect(ownerInfo()).toBeNull();
  });
});
