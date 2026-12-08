import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowRight, ChevronDown } from "lucide-react";
import type { TelegramSettingsWithQuota } from "../../lib/adminExtras";
import { api, type Peer, type PeerTest, type RetentionSettings } from "../../lib/api";
import { kindLabel } from "../../lib/entities";
import { formatAgo } from "../../lib/format";
import { peersQuery, providersQuery, settingQuery } from "../../lib/queries";
import { Button } from "../../ui/Button";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { Segmented } from "../../ui/Segmented";
import { errorText, Skeleton } from "../../ui/States";
import { egressProviders, normalizeR2, normalizeTelegram } from "./form";
import { Section } from "./Section";

const REQ_PRESETS = [
  { value: "7", label: "7d" },
  { value: "14", label: "14d" },
  { value: "30", label: "30d" },
] as const;

const EVT_PRESETS = [
  { value: "7", label: "7d" },
  { value: "30", label: "30d" },
  { value: "90", label: "90d" },
] as const;

function mergePreset(
  presets: readonly { value: string; label: string }[],
  current: number,
): { value: string; label: string }[] {
  const s = String(current);
  if (presets.some((p) => p.value === s)) return [...presets];
  return [...presets, { value: s, label: `${s}d` }].sort((a, b) => Number(a.value) - Number(b.value));
}

export function PeersEgressOverviewCard({ onManagePeers }: { onManagePeers: () => void }) {
  const qc = useQueryClient();
  const peers = useQuery(peersQuery);
  const egress = useQuery(settingQuery("egress"));
  const providers = useQuery(providersQuery);

  const featuredPeer: Peer | undefined = peers.data?.[0];
  const testPeer = useMutation<PeerTest>({
    mutationFn: () => {
      if (!featuredPeer) throw new Error("No peer configured");
      return api.peers.test(featuredPeer.id);
    },
    onSettled: () => void qc.invalidateQueries({ queryKey: ["peers"] }),
  });

  const providerKinds = egressProviders(
    [...new Set((providers.data ?? []).map((p) => p.kind))],
    egress.data ?? {},
  );

  return (
    <Section
      id="peers-egress-overview"
      title="Peers & per-provider egress"
      description="Route browser logins and IP-restricted providers through a residential peer."
      headerAction={
        <button
          type="button"
          onClick={onManagePeers}
          className="inline-flex h-8 items-center gap-1.5 rounded-[10px] border border-lime/25 bg-olive-tint px-3 text-xs font-semibold text-lime transition-colors hover:border-lime/45"
        >
          <span>Manage peers</span>
          <ArrowRight size={12} />
        </button>
      }
    >
      <div className="flex flex-col gap-3">
        {peers.isPending ? (
          <Skeleton className="h-16" />
        ) : featuredPeer ? (
          <div className="rounded-[13px] border border-line bg-panel-2/70 px-3.5 py-3">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div className="min-w-0 flex-1">
                <p className="flex items-center gap-2 text-[13.5px] font-semibold text-fg">
                  <span
                    aria-hidden
                    className={`size-2 shrink-0 rounded-full ${
                      featuredPeer.status === "ok"
                        ? "bg-ok"
                        : featuredPeer.status === "down"
                          ? "bg-bad"
                          : "bg-fg-3"
                    }`}
                  />
                  <span className="truncate">
                    {featuredPeer.name} ·{" "}
                    {featuredPeer.status === "ok"
                      ? "online"
                      : featuredPeer.status === "down"
                        ? "down"
                        : "not checked"}
                    {testPeer.data?.ok && testPeer.data.latency_ms != null
                      ? ` (${testPeer.data.latency_ms} ms)`
                      : ""}
                  </span>
                </p>
                <p className="mt-0.5 truncate font-mono text-[11.5px] text-fg-3 num" title={featuredPeer.url}>
                  {featuredPeer.url}
                  {featuredPeer.last_seen_ms ? ` · seen ${formatAgo(featuredPeer.last_seen_ms)}` : ""}
                </p>
              </div>
              <Button
                size="sm"
                onClick={() => testPeer.mutate()}
                disabled={testPeer.isPending}
                busy={testPeer.isPending}
              >
                {testPeer.isPending ? "Testing…" : "Test peer"}
              </Button>
            </div>
            {testPeer.data && !testPeer.data.ok && (
              <p role="alert" className="mt-2 rounded-lg bg-bad/10 px-2.5 py-1.5 text-xs text-bad">
                Peer unreachable. {testPeer.data.error ?? ""}
              </p>
            )}
            {testPeer.isError && (
              <p role="alert" className="mt-2 rounded-lg bg-bad/10 px-2.5 py-1.5 text-xs text-bad">
                {errorText(testPeer.error)}
              </p>
            )}
          </div>
        ) : (
          <div className="flex items-center justify-between gap-3 rounded-[13px] border border-dashed border-line-2 px-3.5 py-3 text-xs text-fg-3">
            <span>No remote peers configured yet.</span>
            <Button size="sm" onClick={onManagePeers}>
              Add peer
            </Button>
          </div>
        )}

        {egress.isPending ? (
          <Skeleton className="h-24" />
        ) : (
          providerKinds.length > 0 && (
            <div className="grid grid-cols-2 gap-2 sm:grid-cols-3">
              {providerKinds.map((kind) => {
                const entry = egress.data?.[kind];
                const proxied = Boolean(entry?.proxy_url_set);
                return (
                  <button
                    key={kind}
                    type="button"
                    onClick={onManagePeers}
                    className={`flex items-center justify-between gap-2 rounded-[12px] border px-2.5 py-2 text-left transition-colors ${
                      proxied
                        ? "border-lime/30 bg-olive-tint/60 hover:border-lime/50"
                        : "border-line bg-panel-2/60 hover:border-line-2 hover:bg-panel-2"
                    }`}
                  >
                    <div className="flex min-w-0 items-center gap-2">
                      <ProviderLogo kind={kind} name={kindLabel(kind)} size={24} />
                      <div className="min-w-0">
                        <p className="truncate text-[12px] font-semibold text-fg">{kindLabel(kind)}</p>
                        <p
                          className={`truncate text-[11px] num ${
                            proxied ? "font-medium text-lime" : "text-fg-3"
                          }`}
                        >
                          {proxied ? `Proxy •••${entry?.proxy_url_hint ?? ""}` : "Direct"}
                        </p>
                      </div>
                    </div>
                    <ChevronDown size={13} className="shrink-0 text-fg-4" aria-hidden />
                  </button>
                );
              })}
            </div>
          )
        )}
      </div>
    </Section>
  );
}

export function RetentionAlertsSummaryCard({
  onOpenAlerts,
  onOpenRetention,
}: {
  onOpenAlerts: () => void;
  onOpenRetention: () => void;
}) {
  const qc = useQueryClient();
  const retention = useQuery(settingQuery("retention"));
  const telegram = useQuery(settingQuery("telegram"));
  const r2 = useQuery(settingQuery("r2"));

  const saveRetention = useMutation({
    mutationFn: (next: RetentionSettings) => api.settings.put("retention", next),
    onSuccess: () => void qc.invalidateQueries({ queryKey: ["settings", "retention"] }),
  });

  const tg = telegram.data ? normalizeTelegram(telegram.data as Partial<TelegramSettingsWithQuota>) : null;
  const r2Norm = r2.data ? normalizeR2(r2.data) : null;

  function patchRetention(patch: Partial<RetentionSettings>) {
    if (!retention.data) return;
    saveRetention.mutate({ ...retention.data, ...patch });
  }

  return (
    <Section id="retention-alerts-summary" title="Retention, alerts & backups">
      <div className="flex flex-col gap-3">
        {retention.isPending ? (
          <Skeleton className="h-20" />
        ) : retention.data ? (
          <div className="flex flex-col gap-2.5">
            <div className="flex items-center justify-between gap-2">
              <span className="text-[13px] font-medium text-fg-2">Request logs</span>
              <Segmented
                size="sm"
                surface="inset"
                ariaLabel="Quick request logs retention"
                value={String(retention.data.request_days)}
                onChange={(v) => patchRetention({ request_days: Number(v) })}
                options={mergePreset(REQ_PRESETS, retention.data.request_days)}
              />
            </div>
            <div className="flex items-center justify-between gap-2">
              <span className="text-[13px] font-medium text-fg-2">Events</span>
              <Segmented
                size="sm"
                surface="inset"
                ariaLabel="Quick events retention"
                value={String(retention.data.events_days)}
                onChange={(v) => patchRetention({ events_days: Number(v) })}
                options={mergePreset(EVT_PRESETS, retention.data.events_days)}
              />
            </div>
            {saveRetention.isError && (
              <p role="alert" className="text-xs text-bad">
                {errorText(saveRetention.error)}
              </p>
            )}
          </div>
        ) : (
          <button
            type="button"
            onClick={onOpenRetention}
            className="text-left text-xs text-fg-3 hover:text-fg-2"
          >
            Configure retention & bench →
          </button>
        )}

        <div className="h-px bg-line" />

        <div className="flex flex-col gap-2 text-xs">
          <button
            type="button"
            onClick={onOpenAlerts}
            className="flex items-center justify-between gap-3 rounded-lg px-1.5 py-1 text-left transition-colors hover:bg-panel-2"
          >
            <span className="flex items-center gap-2 font-medium text-fg">
              <span aria-hidden className={`size-2 rounded-full ${tg?.enabled ? "bg-ok" : "bg-fg-4"}`} />
              Telegram alerts
            </span>
            <span className="truncate text-fg-3 num">
              {tg?.enabled ? `Quota < ${tg.quota_low_percent}% · Active` : "Off"}
            </span>
          </button>

          <button
            type="button"
            onClick={onOpenAlerts}
            className="flex items-center justify-between gap-3 rounded-lg px-1.5 py-1 text-left transition-colors hover:bg-panel-2"
          >
            <span className="flex items-center gap-2 font-medium text-fg">
              <span aria-hidden className={`size-2 rounded-full ${r2Norm?.enabled ? "bg-ok" : "bg-fg-4"}`} />
              R2 nightly backup
            </span>
            <span className="truncate text-fg-3 num">
              {r2Norm?.enabled
                ? `${retention.data?.backup_keep ?? 7} local · ${r2Norm.keep_days}d R2`
                : "Off"}
            </span>
          </button>
        </div>
      </div>
    </Section>
  );
}
