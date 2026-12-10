import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { UpdateStatus } from "../../lib/api";
import { ShellContext } from "../shell/ShellContext";
import { SystemSection } from "./SystemSection";

beforeAll(() => {
  HTMLDialogElement.prototype.showModal = function showModal() {
    this.setAttribute("open", "");
  };
  HTMLDialogElement.prototype.close = function close() {
    this.removeAttribute("open");
  };
});

afterEach(() => {
  vi.useRealTimers();
  cleanup();
  vi.restoreAllMocks();
});

function jsonReply(status: number, body?: unknown) {
  return new Response(body === undefined ? null : JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

function makeSystem(version = "0.1.27") {
  return {
    version,
    uptime_s: 1200,
    home: "/Users/me/.onebridge",
    db_size_bytes: 2048,
    last_backup_ms: null,
    doctor: [{ check: "Database", ok: true, detail: "OK" }],
  };
}

function makeUpdate(overrides: Partial<UpdateStatus> = {}): UpdateStatus {
  return {
    current: "0.1.27",
    latest: "0.1.27",
    has_update: false,
    release_url: "https://github.com/BadryansahBangsawan/onebridge/releases/tag/v0.1.27",
    published_at: "2026-12-10T02:00:00Z",
    checked_at_ms: Date.now() - 5 * 60_000,
    check_error: null,
    install: { supported: true },
    state: "idle",
    state_error: null,
    ...overrides,
  };
}

function renderSystem(qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })) {
  return {
    qc,
    ...render(
      <QueryClientProvider client={qc}>
        <ShellContext.Provider
          value={{
            caps: {
              browser_login: true,
              version: "0.1.27",
              auth: "loopback",
              api_base: "http://127.0.0.1:20140/v1",
            },
            stream: "live",
            openDrawer: () => {},
            openCommand: () => {},
          }}
        >
          <SystemSection />
        </ShellContext.Provider>
      </QueryClientProvider>,
    ),
  };
}

describe("SystemSection Updates block", () => {
  it("shows loading and error states with Retry, then up-to-date status with Check now", async () => {
    let failFirst = true;
    const urls: string[] = [];

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = String(input);
      urls.push(url);
      if (url.startsWith("/api/admin/system")) return jsonReply(200, makeSystem("0.1.27"));
      if (url === "/api/admin/update") {
        if (failFirst) {
          failFirst = false;
          return jsonReply(500, { error: { code: "internal", message: "Update store unavailable" } });
        }
        return jsonReply(200, makeUpdate());
      }
      if (url === "/api/admin/update?refresh=1") {
        return jsonReply(
          200,
          makeUpdate({
            latest: "0.1.28",
            has_update: true,
            release_url: "https://github.com/BadryansahBangsawan/onebridge/releases/tag/v0.1.28",
          }),
        );
      }
      return jsonReply(404);
    });

    renderSystem();

    const section = await screen.findByRole("region", { name: "Updates" });
    expect(await within(section).findByText(/Update store unavailable/)).toBeTruthy();

    fireEvent.click(within(section).getByRole("button", { name: "Retry" }));
    expect(await within(section).findByText("You're on the latest version (v0.1.27)")).toBeTruthy();
    expect(within(section).getByText(/Last checked/i)).toBeTruthy();
    expect(section.querySelector("time")?.getAttribute("dateTime")).toBeTruthy();

    fireEvent.click(within(section).getByRole("button", { name: "Check now" }));
    expect(await within(section).findByText("OneBridge v0.1.28 available")).toBeTruthy();
    expect(urls).toContain("/api/admin/update?refresh=1");
  });

  it("shows check_error quietly without hiding a cached result", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = String(input);
      if (url === "/api/admin/system") return jsonReply(200, makeSystem("0.1.27"));
      if (url === "/api/admin/update") {
        return jsonReply(
          200,
          makeUpdate({
            check_error: "GitHub API rate limit exceeded",
          }),
        );
      }
      return jsonReply(404);
    });

    renderSystem();

    const section = await screen.findByRole("region", { name: "Updates" });
    expect(await within(section).findByText("You're on the latest version (v0.1.27)")).toBeTruthy();
    expect(within(section).getByText(/Last check failed: GitHub API rate limit exceeded/)).toBeTruthy();
  });

  it("shows reason and copyable monospace command without Update button when install is unsupported", async () => {
    const writeText = vi.fn(async () => {});
    Object.assign(navigator, { clipboard: { writeText } });

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = String(input);
      if (url === "/api/admin/system") return jsonReply(200, makeSystem("0.1.27"));
      if (url === "/api/admin/update") {
        return jsonReply(
          200,
          makeUpdate({
            latest: "0.1.28",
            has_update: true,
            release_url: "https://github.com/BadryansahBangsawan/onebridge/releases/tag/v0.1.28",
            install: {
              supported: false,
              reason: "the binary folder is not writable",
              command: "deploy/deploy.sh bbserver v0.1.28",
            },
          }),
        );
      }
      return jsonReply(404);
    });

    renderSystem();

    const section = await screen.findByRole("region", { name: "Updates" });
    expect(await within(section).findByText("OneBridge v0.1.28 available")).toBeTruthy();
    expect(within(section).getByText(/the binary folder is not writable/i)).toBeTruthy();
    const pre = section.querySelector("pre");
    expect(pre?.textContent).toContain("deploy/deploy.sh bbserver v0.1.28");
    expect(pre?.className).toContain("break-all");
    expect(within(section).queryByRole("button", { name: "Update now" })).toBeNull();

    const hostSection = await screen.findByRole("region", { name: "This host" });
    const dataFolderValue = within(hostSection).getByTitle("/Users/me/.onebridge · 2.0 KB");
    expect(dataFolderValue.className).toContain("break-all");
    expect(dataFolderValue.className).not.toContain("truncate");

    const link = within(section).getByRole("link", { name: /Release notes/i });
    expect(link.getAttribute("href")).toBe(
      "https://github.com/BadryansahBangsawan/onebridge/releases/tag/v0.1.28",
    );
    expect(link.getAttribute("target")).toBe("_blank");

    fireEvent.click(within(section).getByRole("button", { name: /Copy/i }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("deploy/deploy.sh bbserver v0.1.28"));
  });

  it("shows state_error and Retry when state is failed", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = String(input);
      if (url === "/api/admin/system") return jsonReply(200, makeSystem("0.1.27"));
      if (url === "/api/admin/update") {
        return jsonReply(
          200,
          makeUpdate({
            latest: "0.1.28",
            has_update: true,
            state: "failed",
            state_error: "SHA256 checksum mismatch",
          }),
        );
      }
      return jsonReply(404);
    });

    renderSystem();

    const section = await screen.findByRole("region", { name: "Updates" });
    expect(await within(section).findByText("SHA256 checksum mismatch")).toBeTruthy();
    fireEvent.click(within(section).getByRole("button", { name: "Retry" }));
    const dialog = screen.getByRole("dialog");
    expect(dialog.textContent).toContain("Download v0.1.28");
  });

  it("keeps confirm dialog open with error on 409 and keeps cached status when Check now fails", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      if (url === "/api/admin/system") return jsonReply(200, makeSystem("0.1.27"));
      if (url === "/api/admin/update" && method === "GET") {
        return jsonReply(200, makeUpdate({ latest: "0.1.28", has_update: true }));
      }
      if (url === "/api/admin/update?refresh=1" && method === "GET") {
        return jsonReply(429, { error: { code: "rate_limited", message: "Check cooled down" } });
      }
      if (url === "/api/admin/update" && method === "POST") {
        return jsonReply(409, {
          error: { code: "update_in_progress", message: "Another update is already running" },
        });
      }
      return jsonReply(404);
    });

    renderSystem();

    const section = await screen.findByRole("region", { name: "Updates" });
    expect(await within(section).findByText("OneBridge v0.1.28 available")).toBeTruthy();

    fireEvent.click(within(section).getByRole("button", { name: "Check now" }));
    expect(await within(section).findByText(/Last check failed: Check cooled down/)).toBeTruthy();
    expect(within(section).getByText("OneBridge v0.1.28 available")).toBeTruthy();

    fireEvent.click(within(section).getByRole("button", { name: "Update now" }));
    const dialog = screen.getByRole("dialog");
    fireEvent.click(within(dialog).getByRole("button", { name: "Update now" }));
    expect(await within(dialog).findByRole("alert")).toBeTruthy();
    expect(within(dialog).getByRole("alert").textContent).toContain("Another update is already running");
    expect(dialog.hasAttribute("open")).toBe(true);
  });

  it("confirms update, sends one POST on double click, polls every 2s across network errors, and stops on target version", async () => {
    vi.useFakeTimers();
    let pollStep = 0;
    let postCount = 0;
    let currentVersion = "0.1.27";

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      if (url === "/api/admin/system") return jsonReply(200, makeSystem(currentVersion));
      if (url === "/api/admin/update" && method === "POST") {
        postCount += 1;
        expect(JSON.parse(String(init?.body))).toEqual({ version: "0.1.28" });
        return jsonReply(202, { state: "downloading", to: "0.1.28" });
      }
      if (url === "/api/admin/update" && method === "GET") {
        if (pollStep === 0) {
          return jsonReply(
            200,
            makeUpdate({
              latest: "0.1.28",
              has_update: true,
              release_url: "https://github.com/BadryansahBangsawan/onebridge/releases/tag/v0.1.28",
            }),
          );
        }
        if (pollStep === 1) {
          return jsonReply(200, makeUpdate({ latest: "0.1.28", has_update: true, state: "downloading" }));
        }
        if (pollStep === 2) {
          return jsonReply(200, makeUpdate({ latest: "0.1.28", has_update: true, state: "restarting" }));
        }
        if (pollStep === 3) {
          throw new TypeError("Failed to fetch");
        }
        currentVersion = "0.1.28";
        return jsonReply(
          200,
          makeUpdate({ current: "0.1.28", latest: "0.1.28", has_update: false, state: "idle" }),
        );
      }
      return jsonReply(404);
    });

    const { qc } = renderSystem();
    const invalidateSpy = vi.spyOn(qc, "invalidateQueries");

    await act(async () => {
      await vi.advanceTimersByTimeAsync(10);
    });

    const section = screen.getByRole("region", { name: "Updates" });
    const updateBtn = within(section).getByRole("button", { name: "Update now" });
    fireEvent.click(updateBtn);

    const dialog = screen.getByRole("dialog");
    expect(dialog.textContent).toContain(
      "Download v0.1.28, back up the database and restart OneBridge. Requests in progress are cut off during the restart.",
    );

    const confirmBtn = within(dialog).getByRole("button", { name: "Update now" });
    await act(async () => {
      fireEvent.click(confirmBtn);
      fireEvent.click(confirmBtn);
      await vi.advanceTimersByTimeAsync(10);
    });

    expect(postCount).toBe(1);
    expect(within(section).getByText("Downloading…")).toBeTruthy();
    expect((within(section).getByRole("button", { name: "Update now" }) as HTMLButtonElement).disabled).toBe(
      true,
    );

    pollStep = 1;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(2000);
    });
    expect(within(section).getByText("Downloading…")).toBeTruthy();

    pollStep = 2;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(2000);
    });
    expect(within(section).getByText("Restarting…")).toBeTruthy();

    // Network error during restart must not show an error banner.
    pollStep = 3;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(2000);
    });
    expect(within(section).queryByRole("alert")).toBeNull();
    expect(within(section).getByText("Restarting…")).toBeTruthy();

    // Server comes back on v0.1.28.
    pollStep = 4;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(2000);
    });

    expect(within(section).getByText("Updated to v0.1.28")).toBeTruthy();
    expect(invalidateSpy).toHaveBeenCalledWith({ queryKey: ["system"] });
    expect(invalidateSpy).toHaveBeenCalledWith({ queryKey: ["update"] });
  });

  it("gives up after 3 minutes of polling with a clear error and Retry", async () => {
    vi.useFakeTimers();
    let started = false;
    let recovered = false;

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      if (url === "/api/admin/system") return jsonReply(200, makeSystem(recovered ? "0.1.28" : "0.1.27"));
      if (url === "/api/admin/update" && method === "POST") {
        started = true;
        return jsonReply(202, { state: "downloading", to: "0.1.28" });
      }
      if (url === "/api/admin/update" && method === "GET") {
        if (!started) {
          return jsonReply(200, makeUpdate({ latest: "0.1.28", has_update: true }));
        }
        if (!recovered) {
          throw new TypeError("Failed to fetch");
        }
        return jsonReply(
          200,
          makeUpdate({ current: "0.1.28", latest: "0.1.28", has_update: false, state: "idle" }),
        );
      }
      return jsonReply(404);
    });

    renderSystem();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(10);
    });

    const section = screen.getByRole("region", { name: "Updates" });
    fireEvent.click(within(section).getByRole("button", { name: "Update now" }));
    const dialog = screen.getByRole("dialog");
    await act(async () => {
      fireEvent.click(within(dialog).getByRole("button", { name: "Update now" }));
      await vi.advanceTimersByTimeAsync(10);
    });

    await act(async () => {
      await vi.advanceTimersByTimeAsync(180_000);
    });

    const alert = within(section).getByRole("alert");
    expect(alert.textContent).toMatch(/3 minutes/i);
    const retryBtn = within(section).getByRole("button", { name: "Retry" });

    recovered = true;
    await act(async () => {
      fireEvent.click(retryBtn);
      await vi.advanceTimersByTimeAsync(2000);
    });
    expect(within(section).getByText("Updated to v0.1.28")).toBeTruthy();
  });
});
