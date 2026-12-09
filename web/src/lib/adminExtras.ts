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
