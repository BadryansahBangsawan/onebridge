import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { SystemInfoWithServer } from "../../lib/adminExtras";
import { ServerSection } from "./ServerSection";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

function renderServer(payload: SystemInfoWithServer | null, status = 200) {
  vi.spyOn(globalThis, "fetch").mockResolvedValue(
    new Response(JSON.stringify(payload ?? { error: { code: "internal", message: "System unavailable" } }), {
      status,
      headers: { "content-type": "application/json" },
    }),
  );
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <ServerSection />
    </QueryClientProvider>,
  );
}

describe("ServerSection", () => {
  it("renders bind, port, admin key status/origin, master key file, and config/env note read-only", async () => {
    renderServer({
      version: "0.1.5",
      uptime_s: 3600,
      home: "/var/lib/onebridge",
      db_size_bytes: 1024,
      last_backup_ms: null,
      doctor: [],
      server: {
        bind: "127.0.0.1",
        port: 20140,
        admin_key_set: true,
        admin_key_origin: "env",
        master_key_source: "file",
        master_key_file: "/run/credentials/onebridge.service/master.key",
      },
    });

    expect(await screen.findByText("127.0.0.1")).toBeTruthy();
    expect(screen.getByText("20140")).toBeTruthy();
    expect(screen.getByText(/Set/)).toBeTruthy();
    expect(screen.getByText("from environment")).toBeTruthy();
    expect(screen.getByText("/run/credentials/onebridge.service/master.key")).toBeTruthy();
    expect(screen.getByText(/config\.env/i)).toBeTruthy();
    // Strictly read-only: no editable inputs or Save button
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.queryByRole("button", { name: /Save/i })).toBeNull();
  });

  it("renders Keychain master key source and unset admin key cleanly", async () => {
    renderServer({
      version: "0.1.5",
      uptime_s: 60,
      home: "/Users/me/.onebridge",
      db_size_bytes: 512,
      last_backup_ms: null,
      doctor: [],
      server: {
        bind: "127.0.0.1",
        port: 20140,
        admin_key_set: false,
        admin_key_origin: "unset",
        master_key_source: "keychain",
        master_key_file: null,
      },
    });

    expect(await screen.findByText("macOS Keychain")).toBeTruthy();
    expect(screen.getByText("Not set")).toBeTruthy();
  });

  it("shows a Retry error state when /api/admin/system fails", async () => {
    renderServer(null, 500);
    expect(await screen.findByRole("alert")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Retry" })).toBeTruthy();
  });
});
