import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { Capabilities, Peer } from "../../lib/api";
import type { StreamStatus } from "../../lib/stream";
import { PageHeader } from "../../ui/PageHeader";
import { CommandPalette } from "./CommandPalette";
import { PeerDownBanner } from "./PeerDownBanner";
import { type ActiveHost, ShellContext } from "./ShellContext";
import { Sidebar } from "./Sidebar";

const navigateMock = vi.fn();
vi.mock("@tanstack/react-router", () => ({
  useNavigate: () => navigateMock,
  Link: ({ children, to, ...rest }: { children: ReactNode; to: string; [k: string]: unknown }) => (
    <a href={to} {...rest}>
      {children}
    </a>
  ),
}));

beforeAll(() => {
  HTMLDialogElement.prototype.showModal = function showModal() {
    this.setAttribute("open", "");
  };
  HTMLDialogElement.prototype.close = function close() {
    this.removeAttribute("open");
  };
});

afterEach(() => {
  cleanup();
  navigateMock.mockReset();
  vi.restoreAllMocks();
});

describe("CommandPalette", () => {
  it("supports ArrowDown/ArrowUp selection and Enter navigation, and resets query when closed", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(JSON.stringify([]), { status: 200, headers: { "content-type": "application/json" } }),
    );
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const onClose = vi.fn();

    const { rerender } = render(
      <QueryClientProvider client={qc}>
        <CommandPalette open onClose={onClose} />
      </QueryClientProvider>,
    );

    const input = screen.getByPlaceholderText(/Filter pages/i) as HTMLInputElement;
    await Promise.resolve();
    expect(document.activeElement).toBe(input);
    // Move selection from Overview (0) -> Logs (1) -> Usage (2) -> back to Logs (1)
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "ArrowUp" });
    fireEvent.keyDown(input, { key: "Enter" });

    expect(navigateMock).toHaveBeenCalledWith({ to: "/logs" });
    expect(onClose).toHaveBeenCalled();

    // Typing then closing via parent open=false resets query when reopened
    fireEvent.change(input, { target: { value: "settings" } });
    expect(input.value).toBe("settings");
    rerender(
      <QueryClientProvider client={qc}>
        <CommandPalette open={false} onClose={onClose} />
      </QueryClientProvider>,
    );
    rerender(
      <QueryClientProvider client={qc}>
        <CommandPalette open onClose={onClose} />
      </QueryClientProvider>,
    );
    expect((screen.getByPlaceholderText(/Filter pages/i) as HTMLInputElement).value).toBe("");
  });
});

const LOCAL_CAPS: Capabilities = {
  browser_login: true,
  version: "0.1.4",
  auth: "loopback",
  api_base: "http://127.0.0.1:20193/v1",
  host_name: "mac",
};

const BB_PEER: Peer = {
  id: "peer-bb",
  name: "bbserver",
  url: "http://127.0.0.1:20196",
  admin_key_hint: "9999",
  cf_client_id_set: false,
  status: "ok",
  last_seen_ms: Date.now() - 120_000,
};

function jsonReply(body: unknown) {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { "content-type": "application/json" },
  });
}

describe("HostSwitch in Sidebar", () => {
  it("lists local host and peers in a segmented control, shows Configure/Routing with combos badge, and switches active host on click", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/admin/peers") return jsonReply([BB_PEER]);
      if (path === "/api/admin/combos") {
        return jsonReply([
          { name: "coding-free", mode: "fallback", stickiness: 0, steps: [], updated_at_ms: 1 },
          { name: "vision-pro", mode: "fallback", stickiness: 0, steps: [], updated_at_ms: 1 },
        ]);
      }
      if (path === "/api/admin/overview") {
        return jsonReply({
          today: { requests: 0, tokens: 0, error_rate: 0, ttft_p50_ms: null },
          per_minute: [],
          providers: [],
          attention: [],
          activity: [],
        });
      }
      if (path === "/api/admin/system") {
        return jsonReply({ version: "0.1.4", uptime_s: 3600, home: "/tmp", db_size_bytes: 10, doctor: [] });
      }
      return jsonReply([]);
    });

    const selectHost = vi.fn();
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const host: ActiveHost = {
      peerId: null,
      name: "mac",
      localName: "mac",
      isPeer: false,
      peer: null,
      down: false,
      error: null,
      retrying: false,
    };

    render(
      <QueryClientProvider client={qc}>
        <ShellContext.Provider
          value={{
            caps: LOCAL_CAPS,
            localCaps: LOCAL_CAPS,
            stream: "live",
            openDrawer: () => {},
            openCommand: () => {},
            host,
            selectHost,
          }}
        >
          <Sidebar collapsed={false} pathname="/routing" />
        </ShellContext.Provider>
      </QueryClientProvider>,
    );

    const sectionLabel = screen.getByText("Configure");
    expect(sectionLabel.className).toContain("text-[11px]");
    expect(sectionLabel.className).toContain("text-fg-3");
    const routingLink = screen.getByRole("link", { name: /Routing/i });
    expect(routingLink.getAttribute("href")).toBe("/routing");
    await waitFor(() => expect(routingLink.textContent).toContain("2"));

    const keysLink = screen.getByRole("link", { name: /API keys/i });
    expect(keysLink.getAttribute("href")).toBe("/keys");
    const links = screen.getAllByRole("link");
    const modelsIdx = links.findIndex((el) => el.getAttribute("href") === "/models");
    const keysIdx = links.findIndex((el) => el.getAttribute("href") === "/keys");
    expect(modelsIdx).toBeGreaterThan(-1);
    expect(keysIdx).toBe(modelsIdx + 1);

    const localBtn = await screen.findByRole("button", { name: /^mac$/i });
    const peerBtn = await screen.findByRole("button", { name: /^bbserver$/i });
    expect(localBtn.getAttribute("aria-pressed")).toBe("true");
    expect(peerBtn.getAttribute("aria-pressed")).toBe("false");

    fireEvent.click(peerBtn);
    expect(selectHost).toHaveBeenCalledWith("peer-bb");
  });

  it("uses server provider health counts directly in Sidebar without downgrading per-model cooldowns", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/admin/providers") {
        return jsonReply([
          {
            id: "commandcode",
            kind: "commandcode",
            display: "Command Code",
            enabled: true,
            health: "down",
            accounts_ready: 0,
            accounts_blocked: 1,
            accounts_disabled: 0,
            accounts_total: 1,
            models: 12,
            endpoint: "/p/commandcode/v1",
            strategy: "rotate",
            gates: { rpm: 0, concurrency: 2, queue_wait_ms: 30000, min_interval_ms: 0 },
            settings: {},
            removable: false,
          },
          {
            id: "freepi",
            kind: "freepi",
            display: "FreePi",
            enabled: true,
            health: "healthy",
            accounts_ready: 1,
            accounts_blocked: 0,
            accounts_disabled: 0,
            accounts_total: 1,
            models: 10,
            endpoint: "/p/freepi/v1",
            strategy: "fill-first",
            gates: { rpm: 0, concurrency: 1, queue_wait_ms: 30000, min_interval_ms: 0 },
            settings: { auto_ad: true },
            removable: false,
            profile: { avatar: "kitsune", color: "#7DD3FC", image_url: null },
          },
          {
            id: "free",
            kind: "free",
            display: "Free lane",
            enabled: true,
            health: "healthy",
            accounts_ready: 1,
            accounts_blocked: 0,
            accounts_disabled: 0,
            accounts_total: 1,
            models: 10,
            endpoint: "/p/free/v1",
            strategy: "rotate",
            gates: { rpm: 0, concurrency: 4, queue_wait_ms: 30000, min_interval_ms: 0 },
            settings: {},
            removable: false,
          },
        ]);
      }
      if (path === "/api/admin/accounts") {
        return jsonReply([
          {
            id: "acc-fc-1",
            provider: "commandcode",
            name: "fc-main",
            label: "",
            group: "",
            plan: "",
            priority: 0,
            status: "expired",
            status_reason: "",
            quota: [],
            details: {},
            proxy_url_set: false,
            secret_hint: "9f2a",
            created_at_ms: 1700000000000,
          },
          {
            id: "acc-fp-1",
            provider: "freepi",
            name: "fp-main",
            label: "",
            group: "",
            plan: "",
            priority: 0,
            status: "active",
            status_reason: "",
            cooldown_until_ms: Date.now() + 120_000,
            cooldown_reason: "rate_limited",
            quota: [],
            details: {},
            proxy_url_set: false,
            secret_hint: "3344",
            created_at_ms: 1700000000000,
          },
        ]);
      }
      if (path === "/api/admin/overview") {
        return jsonReply({
          today: { requests: 0, tokens: 0, error_rate: 0, ttft_p50_ms: null },
          per_minute: [],
          providers: [],
          attention: [],
          activity: [],
        });
      }
      if (path === "/api/admin/system") {
        return jsonReply({ version: "0.1.8", uptime_s: 10, home: "/tmp", db_size_bytes: 0, doctor: [] });
      }
      return jsonReply([]);
    });

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const { container } = render(
      <QueryClientProvider client={qc}>
        <ShellContext.Provider
          value={{
            caps: LOCAL_CAPS,
            localCaps: LOCAL_CAPS,
            stream: "live",
            openDrawer: () => {},
            openCommand: () => {},
          }}
        >
          <Sidebar collapsed={false} />
        </ShellContext.Provider>
      </QueryClientProvider>,
    );

    await waitFor(() => expect(screen.getByText("2 of 3 healthy")).toBeTruthy());
    const upstreamsLabel = screen.getByText("Upstreams");
    expect(upstreamsLabel.className).toContain("text-[11px]");
    expect(upstreamsLabel.className).toContain("text-fg-3");
    expect(screen.getByText("2/3")).toBeTruthy();
    expect(screen.getByTitle("Command Code · Down")).toBeTruthy();
    expect(screen.getByTitle("FreePi · Healthy")).toBeTruthy();
    // FreePi has a chosen profile avatar (kitsune + #7DD3FC); Command Code keeps its stock logo.
    const freepiLink = screen.getByTitle("FreePi · Healthy");
    const kitsuneSvg = freepiLink.querySelector('svg[data-avatar="kitsune"]');
    expect(kitsuneSvg).toBeTruthy();
    expect(freepiLink.innerHTML.toLowerCase()).toContain("#7dd3fc");
    const commandcodeLink = screen.getByTitle("Command Code · Down");
    expect(commandcodeLink.querySelector("img")).toBeTruthy();
    expect(container.querySelectorAll('svg[data-avatar="kitsune"]')).toHaveLength(1);
    expect(screen.getByTitle("Free lane · Healthy")).toBeTruthy();
  });

  it("shows an accessible Update available dot on Settings when has_update is true, including when collapsed", async () => {
    let hasUpdate = true;
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/admin/update") {
        return jsonReply({
          current: "0.1.27",
          latest: hasUpdate ? "0.1.28" : "0.1.27",
          has_update: hasUpdate,
          release_url: "https://github.com/BadryansahBangsawan/onebridge/releases/tag/v0.1.28",
          published_at: null,
          checked_at_ms: 1_765_500_000_000,
          check_error: null,
          install: { supported: true },
          state: "idle",
          state_error: null,
        });
      }
      if (path === "/api/admin/overview") {
        return jsonReply({
          today: { requests: 0, tokens: 0, error_rate: 0, ttft_p50_ms: null },
          per_minute: [],
          providers: [],
          attention: [],
          activity: [],
        });
      }
      if (path === "/api/admin/system") {
        return jsonReply({ version: "0.1.27", uptime_s: 10, home: "/tmp", db_size_bytes: 0, doctor: [] });
      }
      return jsonReply([]);
    });

    const renderSidebar = (collapsed: boolean) => {
      const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
      return render(
        <QueryClientProvider client={qc}>
          <ShellContext.Provider
            value={{
              caps: LOCAL_CAPS,
              localCaps: LOCAL_CAPS,
              stream: "live",
              openDrawer: () => {},
              openCommand: () => {},
            }}
          >
            <Sidebar collapsed={collapsed} pathname="/" />
          </ShellContext.Provider>
        </QueryClientProvider>,
      );
    };

    renderSidebar(false);
    expect(await screen.findByLabelText("Update available")).toBeTruthy();
    const settingsLink = screen.getByRole("link", { name: /Settings/i });
    expect(settingsLink.getAttribute("href")).toBe("/settings");
    expect(settingsLink.querySelector('[aria-label="Update available"]')).toBeTruthy();

    cleanup();
    renderSidebar(true);
    expect(await screen.findByLabelText("Update available")).toBeTruthy();
    const collapsedLink = screen.getByRole("link", { name: /Settings/i });
    expect(collapsedLink.querySelector('[aria-label="Update available"]')).toBeTruthy();

    cleanup();
    hasUpdate = false;
    renderSidebar(false);
    await waitFor(() => expect(screen.getByRole("link", { name: /Settings/i })).toBeTruthy());
    await waitFor(() => expect(screen.queryByLabelText("Update available")).toBeNull());
  });
});

describe("PeerDownBanner", () => {
  it("shows last healthy time, Retry, and Switch to local host without breaking local host", () => {
    const retryHost = vi.fn();
    const selectHost = vi.fn();
    const lastHealthy = Date.now() - 180_000;
    const host: ActiveHost = {
      peerId: "peer-bb",
      name: "bbserver",
      localName: "mac",
      isPeer: true,
      peer: { ...BB_PEER, status: "down", last_seen_ms: lastHealthy },
      down: true,
      error: new Error("the peer did not answer"),
      retrying: false,
    };

    render(
      <ShellContext.Provider
        value={{
          caps: LOCAL_CAPS,
          localCaps: LOCAL_CAPS,
          stream: "down",
          openDrawer: () => {},
          openCommand: () => {},
          host,
          selectHost,
          retryHost,
        }}
      >
        <PeerDownBanner />
      </ShellContext.Provider>,
    );

    const alert = screen.getByRole("alert");
    expect(alert.textContent).toMatch(/bbserver is unreachable/i);
    expect(alert.textContent).toMatch(/Last healthy/i);
    expect(alert.querySelector("time")?.getAttribute("dateTime")).toBe(new Date(lastHealthy).toISOString());

    fireEvent.click(screen.getByRole("button", { name: /Retry/i }));
    expect(retryHost).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: /Switch to mac/i }));
    expect(selectHost).toHaveBeenCalledWith(null);
  });
});

describe("phone touch targets", () => {
  it("gives the menu, drawer close, header actions and drawer nav rows 44 px targets on phones without changing desktop", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async () => jsonReply([]));
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const { container } = render(
      <QueryClientProvider client={qc}>
        <ShellContext.Provider
          value={{
            caps: LOCAL_CAPS,
            localCaps: LOCAL_CAPS,
            stream: "live",
            openDrawer: () => {},
            openCommand: () => {},
          }}
        >
          <PageHeader title="Overview" actions={<button type="button">Action</button>} />
          <Sidebar collapsed={false} onClose={() => {}} pathname="/" />
        </ShellContext.Provider>
      </QueryClientProvider>,
    );

    expect(screen.getByRole("button", { name: "Open menu" }).className).toContain("size-11");
    expect(screen.getByRole("button", { name: "Close menu" }).className).toContain("size-11");
    const actionsWrapper = screen.getByRole("button", { name: "Action" }).parentElement;
    expect(actionsWrapper?.className).toContain("[&>button]:min-h-11");
    const logsLink = container.querySelector('a[href="/logs"]') as HTMLElement;
    expect(logsLink.className).toContain("h-11");
    expect(logsLink.className).toContain("lg:h-[38px]");
  });
});

describe("stream status", () => {
  function renderSidebar(stream: StreamStatus, collapsed = false) {
    vi.spyOn(globalThis, "fetch").mockImplementation(async () => jsonReply([]));
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    return render(
      <QueryClientProvider client={qc}>
        <ShellContext.Provider
          value={{
            caps: LOCAL_CAPS,
            localCaps: LOCAL_CAPS,
            stream,
            openDrawer: () => {},
            openCommand: () => {},
          }}
        >
          <Sidebar collapsed={collapsed} pathname="/" />
        </ShellContext.Provider>
      </QueryClientProvider>,
    );
  }

  it("exposes streamLabel as a status and shows visible text while reconnecting or offline", () => {
    renderSidebar("down");
    let status = screen.getByRole("status");
    expect(status.textContent).toBe("Offline");
    expect(status.className).not.toContain("sr-only");
    cleanup();

    renderSidebar("reconnecting");
    status = screen.getByRole("status");
    expect(status.textContent).toBe("Reconnecting");
    expect(status.className).not.toContain("sr-only");
    cleanup();

    renderSidebar("live");
    status = screen.getByRole("status");
    expect(status.textContent).toBe("Live");
    expect(status.className).toContain("sr-only");
    cleanup();

    renderSidebar("down", true);
    expect(screen.getByRole("status").textContent).toBe("Offline");
  });
});

describe("Upstreams strip", () => {
  function renderWith(count: number) {
    const list = Array.from({ length: count }, (_, i) => ({
      id: `p${i}`,
      kind: "custom",
      display: `Provider ${i}`,
      enabled: true,
      health: "healthy",
    }));
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) =>
      String(input) === "/api/admin/providers" ? jsonReply(list) : new Response("{}", { status: 404 }),
    );
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ShellContext.Provider
          value={{
            caps: LOCAL_CAPS,
            localCaps: LOCAL_CAPS,
            stream: "live",
            openDrawer: () => {},
            openCommand: () => {},
          }}
        >
          <Sidebar collapsed={false} pathname="/" />
        </ShellContext.Provider>
      </QueryClientProvider>,
    );
  }

  it("shows at most five tiles, which is what the sidebar and the phone drawer have room for", async () => {
    renderWith(8);
    expect((await screen.findByTitle("View all 8 upstreams")).textContent).toBe("+4");
    expect(screen.getAllByTitle(/^Provider \d/)).toHaveLength(4);
    cleanup();

    renderWith(5);
    expect(await screen.findAllByTitle(/^Provider \d/)).toHaveLength(5);
    expect(screen.queryByTitle(/^View all/)).toBeNull();
  });
});

describe("PageHeader host indicator", () => {
  it("shows the active host in document.title and renders a host pill when viewing a peer", async () => {
    const host: ActiveHost = {
      peerId: "peer-bb",
      name: "bbserver",
      localName: "mac",
      isPeer: true,
      peer: BB_PEER,
      down: false,
      error: null,
      retrying: false,
    };

    render(
      <ShellContext.Provider
        value={{
          caps: { ...LOCAL_CAPS, host_name: "bbserver", browser_login: false },
          localCaps: LOCAL_CAPS,
          stream: "live",
          openDrawer: () => {},
          openCommand: () => {},
          host,
        }}
      >
        <PageHeader title="Accounts" />
      </ShellContext.Provider>,
    );

    await waitFor(() => expect(document.title).toBe("Accounts · bbserver · OneBridge"));
    expect(screen.getByText("bbserver")).toBeTruthy();
  });
});
