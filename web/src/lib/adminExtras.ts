// Round-2 admin API endpoints built in parallel with api.ts routing work.
// Every call goes through the shared request() helper from ./api so peer/host routing applies automatically.
import { queryOptions } from "@tanstack/react-query";
import {
  type Cap,
  type CreatedKey,
  type Model,
  type ModelCaps,
  request,
  type SystemInfo,
  type TelegramSettings,
} from "./api";

export type ModelWithOverride = Model & {
  overridden?: boolean;
};

export interface ModelOverridePatch {
  display?: string | null;
  context?: number | null;
  caps?: Partial<Record<keyof ModelCaps, Cap>>;
}

export type AdminKeyOrigin = "env" | "config" | "cli" | "unset";
export type MasterKeySource = "keychain" | "file";

export interface ServerConfigInfo {
  bind: string;
  port: number;
  admin_key_set: boolean;
  admin_key_origin: AdminKeyOrigin;
  master_key_source: MasterKeySource;
  master_key_file: string | null;
}

export type SystemInfoWithServer = SystemInfo & {
  server?: ServerConfigInfo;
};

export type ImportSourceId = "gsb" | "freecode" | "freepi" | "commandcode" | "agy";

export interface ImportSource {
  id: ImportSourceId | string;
  path: string;
  found: boolean;
  accounts: number;
}

export interface ImportSourcesResponse {
  sources: ImportSource[];
}

export interface ImportedAccount {
  provider: string;
  name: string;
  updated: boolean;
}

export interface SkippedImport {
  source: string;
  reason: string;
}

export interface ImportResult {
  imported: ImportedAccount[];
  skipped: SkippedImport[];
}

/** Which models `/v1/models` lists (docs/specs/stable-models.md). */
export type ModelListingMode = "stable" | "all";

type ModelRef = Pick<Model, "provider" | "upstream_id">;

/** The server takes at most this many models per bulk call. */
const BULK_MODELS_MAX = 500;

/** Sends `models` in calls of at most 500 and adds up the counts the server returns. */
async function inBatches(
  models: ModelRef[],
  send: (batch: { provider: string; model_id: string }[]) => Promise<number>,
): Promise<number> {
  let total = 0;
  for (let start = 0; start < models.length; start += BULK_MODELS_MAX) {
    const batch = models
      .slice(start, start + BULK_MODELS_MAX)
      .map((m) => ({ provider: m.provider, model_id: m.upstream_id }));
    total += await send(batch);
  }
  return total;
}

export type TelegramSettingsWithQuota = TelegramSettings & {
  quota_low_percent?: number;
};

const enc = encodeURIComponent;

export const adminExtras = {
  models: {
    patchOverride: (provider: string, modelId: string, body: ModelOverridePatch) =>
      request<ModelWithOverride>("PATCH", `/api/admin/models/${enc(provider)}/${enc(modelId)}`, body),
    resetOverride: (provider: string, modelId: string) =>
      request<void>("DELETE", `/api/admin/models/${enc(provider)}/${enc(modelId)}/override`),
    /** Tombstones the model: out of `/v1/models` and routing, and no sync brings it back. */
    remove: (provider: string, modelId: string) =>
      request<void>("DELETE", `/api/admin/models/${enc(provider)}/${enc(modelId)}`),
    restore: (provider: string, modelId: string) =>
      request<void>("POST", `/api/admin/models/${enc(provider)}/${enc(modelId)}/restore`),
    /** Removes the given models; returns how many the server changed. */
    removeMany: (models: ModelRef[]) =>
      inBatches(models, async (batch) => {
        const res = await request<{ removed: number }>("POST", "/api/admin/models/remove", { models: batch });
        return res.removed;
      }),
    /** Restores the given removed models; returns how many the server changed. */
    restoreMany: (models: ModelRef[]) =>
      inBatches(models, async (batch) => {
        const res = await request<{ restored: number }>("POST", "/api/admin/models/restore", {
          models: batch,
        });
        return res.restored;
      }),
    listing: () => request<{ mode: ModelListingMode }>("GET", "/api/admin/settings/model-listing"),
    setListing: (mode: ModelListingMode) =>
      request<void>("PUT", "/api/admin/settings/model-listing", { mode }),
    /** Removes every `gone` model of one provider, or of all when `provider` is empty. */
    removeGone: (provider?: string) =>
      request<{ removed: number }>("POST", "/api/admin/models/remove-gone", provider ? { provider } : {}),
  },
  keys: {
    rotate: (id: string) => request<CreatedKey>("POST", `/api/admin/keys/${enc(id)}/rotate`),
  },
  importBridges: {
    sources: () => request<ImportSourcesResponse>("GET", "/api/admin/import/sources"),
    run: (sources?: string[]) =>
      request<ImportResult>("POST", "/api/admin/import", sources ? { sources } : {}),
  },
};

export const importSourcesQuery = queryOptions({
  queryKey: ["import-sources"],
  queryFn: adminExtras.importBridges.sources,
});
