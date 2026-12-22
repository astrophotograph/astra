// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { useState } from "react";
import SubdomainCard from "./SubdomainCard";
import type { SessionUser } from "@/lib/auth-web";

const { toastSuccess, toastError } = vi.hoisted(() => ({
  toastSuccess: vi.fn(),
  toastError: vi.fn(),
}));
vi.mock("sonner", () => ({
  toast: { success: toastSuccess, error: toastError },
}));

const base: SessionUser = {
  userId: "u-1",
  username: "erewhon",
  displayName: "E",
  role: "owner",
  status: "active",
  subdomainEnabled: false,
  subdomainHost: "erewhon.astra.test",
};

/** The card as Settings mounts it: the parent owns the user. */
function Harness({ initial }: { initial: SessionUser | null }) {
  const [user, setUser] = useState(initial);
  return <SubdomainCard user={user} onChange={setUser} />;
}

function jsonResponse(status: number, body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

const fetchMock = vi.fn<typeof fetch>();

beforeEach(() => {
  vi.stubGlobal("fetch", fetchMock);
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  fetchMock.mockReset();
  toastSuccess.mockReset();
  toastError.mockReset();
});

const theSwitch = () => screen.getByRole("switch");

describe("SubdomainCard", () => {
  it("has no switch when the account cannot have an address", () => {
    render(
      <Harness
        initial={{ ...base, username: "star_gazer", subdomainHost: null }}
      />,
    );
    expect(screen.queryByRole("switch")).toBeNull();
    expect(
      screen.getByText(/@star_gazer cannot be used as a web address/),
    ).toBeInTheDocument();
  });

  it("says so when there is no username at all", () => {
    render(
      <Harness initial={{ ...base, username: null, subdomainHost: null }} />,
    );
    expect(screen.queryByRole("switch")).toBeNull();
    expect(screen.getByText(/has no username yet/)).toBeInTheDocument();
  });

  it("shows nothing actionable while the session is loading", () => {
    render(<Harness initial={null} />);
    expect(screen.queryByRole("switch")).toBeNull();
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("off: shows the address as text and where the galleries are now", () => {
    render(<Harness initial={base} />);
    expect(theSwitch()).not.toBeChecked();
    expect(screen.getByText("http://erewhon.astra.test")).toBeInTheDocument();
    expect(screen.queryByRole("link")).toBeNull();
    expect(
      screen.getByText(
        /Your public galleries are at localhost(:\d+)?\/@erewhon\./,
      ),
    ).toBeInTheDocument();
  });

  it("on: the address is a link that opens in a new tab", () => {
    render(<Harness initial={{ ...base, subdomainEnabled: true }} />);
    expect(theSwitch()).toBeChecked();
    const link = screen.getByRole("link", {
      name: "http://erewhon.astra.test",
    });
    expect(link).toHaveAttribute("href", "http://erewhon.astra.test");
    expect(link).toHaveAttribute("target", "_blank");
    expect(screen.getByText(/keep working/)).toBeInTheDocument();
    expect(screen.getByText(/shared with a circle/)).toBeInTheDocument();
  });

  it("uses the address the server gives, not the username", () => {
    render(
      <Harness
        initial={{
          ...base,
          subdomainEnabled: true,
          subdomainHost: "deepfield.astra.test",
        }}
      />,
    );
    expect(
      screen.getByRole("link", { name: "http://deepfield.astra.test" }),
    ).toBeInTheDocument();
    expect(screen.getByText(/\/@erewhon keep working/)).toBeInTheDocument();
  });

  it("switching on sends the PUT and shows the returned state", async () => {
    fetchMock.mockResolvedValueOnce(
      jsonResponse(200, { ...base, subdomainEnabled: true }),
    );
    render(<Harness initial={base} />);
    fireEvent.click(theSwitch());

    await waitFor(() => expect(theSwitch()).toBeChecked());
    expect(fetchMock).toHaveBeenCalledTimes(1);
    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toBe("/api/me/subdomain");
    expect(init?.method).toBe("PUT");
    expect(init?.credentials).toBe("same-origin");
    expect(JSON.parse(String(init?.body))).toEqual({ enabled: true });
    expect(toastSuccess).toHaveBeenCalledWith(
      "Your galleries are now at erewhon.astra.test",
    );
    expect(screen.getByRole("link")).toBeInTheDocument();
  });

  it("switching off sends enabled: false", async () => {
    fetchMock.mockResolvedValueOnce(
      jsonResponse(200, { ...base, subdomainEnabled: false }),
    );
    render(<Harness initial={{ ...base, subdomainEnabled: true }} />);
    fireEvent.click(theSwitch());

    await waitFor(() => expect(theSwitch()).not.toBeChecked());
    expect(JSON.parse(String(fetchMock.mock.calls[0][1]?.body))).toEqual({
      enabled: false,
    });
    expect(toastSuccess).toHaveBeenCalledWith("Gallery subdomain switched off");
  });

  it("a 409 shows the server's reason and leaves the switch off", async () => {
    fetchMock.mockResolvedValueOnce(
      jsonResponse(409, {
        error: "subdomain unavailable",
        message: "this web address is already in use",
      }),
    );
    render(<Harness initial={base} />);
    fireEvent.click(theSwitch());

    await waitFor(() =>
      expect(toastError).toHaveBeenCalledWith(
        "this web address is already in use",
      ),
    );
    expect(theSwitch()).not.toBeChecked();
    expect(theSwitch()).not.toBeDisabled();
    expect(toastSuccess).not.toHaveBeenCalled();
  });

  it("a network failure is reported and changes nothing", async () => {
    fetchMock.mockRejectedValueOnce(new Error("Failed to fetch"));
    render(<Harness initial={{ ...base, subdomainEnabled: true }} />);
    fireEvent.click(theSwitch());

    await waitFor(() =>
      expect(toastError).toHaveBeenCalledWith("Failed to fetch"),
    );
    expect(theSwitch()).toBeChecked();
  });
});
