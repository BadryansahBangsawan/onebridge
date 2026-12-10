import { type QueryClient, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ChevronDown, ChevronRight, RefreshCw, Shuffle, Trash2, Upload } from "lucide-react";
import { type ChangeEvent, type FormEvent, type KeyboardEvent, useEffect, useRef, useState } from "react";
import {
  AVATAR_COLORS,
  AVATAR_TEMPLATES,
  avatarLabel,
  ProviderAvatar,
} from "../../components/ProviderAvatar";
import {
  ApiError,
  type AvatarKind,
  api,
  type Gates,
  type Provider,
  type ProviderProfile,
  type Strategy,
} from "../../lib/api";
import { providerTitle, STRATEGY_HINT, STRATEGY_LABEL } from "../../lib/entities";
import { settingQuery } from "../../lib/queries";
import { useMediaQuery } from "../../lib/useMediaQuery";
import { Button } from "../../ui/Button";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import { Dialog } from "../../ui/Dialog";
import { Field, Select, TextInput } from "../../ui/Fields";
import { Segmented } from "../../ui/Segmented";
import { errorText } from "../../ui/States";
import { Toggle } from "../../ui/Toggle";
import { type ProviderV3, providersApi, type UnknownModelsMode } from "./api";

const STRATEGIES: Strategy[] = ["rotate", "lru", "priority", "fill-first", "sticky"];

/** Gemini's `default_effort` setting (docs/specs/key-model-access.md §7). */
type Effort = "low" | "medium" | "high";
const EFFORTS: Effort[] = ["low", "medium", "high"];
const EFFORT_LABEL: Record<Effort, string> = { low: "Low", medium: "Medium", high: "High" };
const effortOf = (value: unknown): Effort => (value === "low" || value === "high" ? value : "medium");
type GateKey = "rpm" | "concurrency" | "queue_wait_ms" | "min_interval_ms";
const GATE_LABEL: Record<GateKey, string> = {
  rpm: "Requests / minute",
  concurrency: "Parallel requests",
  queue_wait_ms: "Queue wait (ms)",
  min_interval_ms: "Min gap (ms)",
};

/** Field text to gate value. RPM: empty or 0 means "no limit" (null). */
function gateInput(key: GateKey, text: string): number | null {
  if (key !== "rpm") return Number(text);
  if (text.trim() === "") return null;
  const n = Number(text);
  return n === 0 ? null : n;
}

const MAX_AVATAR_BYTES = 256 * 1024;
const ALLOWED_AVATAR_TYPES = new Set(["image/png", "image/jpeg", "image/webp"]);
const GRID_AVATARS: readonly AvatarKind[] = ["letter", ...AVATAR_TEMPLATES.map((t) => t.id)];
const GRID_COLS = 7;

export function validateAvatarFile(file: File): string | null {
  const mime = file.type.toLowerCase();
  const ext = file.name.toLowerCase().split(".").pop() ?? "";
  if (ext === "svg" || (mime && !ALLOWED_AVATAR_TYPES.has(mime))) {
    return "Unsupported image format. Use PNG, JPG, or WebP.";
  }
  if (!mime && ext !== "png" && ext !== "jpg" && ext !== "jpeg" && ext !== "webp") {
    return "Unsupported image format. Use PNG, JPG, or WebP.";
  }
  if (file.size > MAX_AVATAR_BYTES) {
    return "Image must be 256 KB or smaller.";
  }
  return null;
}

export function ProviderSettingsDialog({
  provider,
  onClose,
}: {
  provider: Provider | null;
  onClose: () => void;
}) {
  const qc = useQueryClient();
  const open = provider !== null;
  const dirtyRef = useRef(false);
  const [confirmDiscard, setConfirmDiscard] = useState(false);

  // Reset discard guard when provider changes or dialog closes.
  const providerId = provider?.id ?? null;
  // biome-ignore lint/correctness/useExhaustiveDependencies: reset dialog-level dirty state when target provider changes
  useEffect(() => {
    dirtyRef.current = false;
    setConfirmDiscard(false);
  }, [providerId]);

  function requestClose() {
    if (dirtyRef.current) {
      setConfirmDiscard(true);
      return;
    }
    onClose();
  }

  return (
    <>
      <Dialog
        open={open}
        onClose={requestClose}
        title={provider ? `Configure ${providerTitle(provider)}` : "Configure provider"}
        width={560}
        sheetOnMobile
      >
        {/* Keyed by provider so the form starts from that provider's values each time. */}
        {provider && (
          <SettingsForm
            key={provider.id}
            provider={provider}
            onClose={onClose}
            onRequestClose={requestClose}
            dirtyRef={dirtyRef}
            qc={qc}
          />
        )}
      </Dialog>

      <ConfirmDialog
        open={confirmDiscard}
        onClose={() => setConfirmDiscard(false)}
        title="Discard changes?"
        body={
          provider
            ? `Your unsaved changes to ${providerTitle(provider)} will be lost.`
            : "Your unsaved changes will be lost."
        }
        confirmLabel="Discard"
        danger
        onConfirm={async () => {
          dirtyRef.current = false;
          setConfirmDiscard(false);
          onClose();
        }}
      />
    </>
  );
}

function SettingsForm({
  provider,
  onClose,
  onRequestClose,
  dirtyRef,
  qc,
}: {
  provider: Provider;
  onClose: () => void;
  onRequestClose: () => void;
  dirtyRef: { current: boolean };
  qc: QueryClient;
}) {
  const p3 = provider as ProviderV3;
  const isPhone = useMediaQuery("(max-width: 639px)");
  const isAgy = provider.kind === "antigravity";

  const initialAvatar: AvatarKind = provider.profile?.avatar ?? "letter";
  const initialColor: string | null = provider.profile?.color ?? null;
  const initialImageUrl: string | null = provider.profile?.image_url ?? null;

  const [display, setDisplay] = useState(provider.display);
  const [avatar, setAvatar] = useState<AvatarKind>(initialAvatar);
  const [color, setColor] = useState<string | null>(initialColor);
  const [pendingFile, setPendingFile] = useState<File | null>(null);
  const [previewUrl, setPreviewUrl] = useState<string | null>(null);
  const [removeUploaded, setRemoveUploaded] = useState(false);
  const [uploadError, setUploadError] = useState<string | null>(null);

  const [strategy, setStrategy] = useState<Strategy>(provider.strategy);
  const [gates, setGates] = useState<Gates>(provider.gates);
  const [reserve, setReserve] = useState(provider.gates.reserve_percent ?? 5);
  const initialUnknown =
    (p3.unknown_models ?? (provider.settings.unknown_models as UnknownModelsMode | undefined)) === "strict"
      ? "strict"
      : "passthrough";
  const [unknownModels, setUnknownModels] = useState<UnknownModelsMode>(initialUnknown);
  const autoAd = provider.settings.auto_ad === true;
  const [autoAdOn, setAutoAdOn] = useState(autoAd);
  const isGemini = provider.kind === "gemini";
  const initialEffort = effortOf(provider.settings.default_effort);
  const [effort, setEffort] = useState<Effort>(initialEffort);

  // Antigravity reserve % (moved from Settings -> Configure).
  const agySetting = useQuery({ ...settingQuery("agy"), enabled: isAgy });
  const initialAgyReserve = agySetting.data?.reserve_percent ?? p3.antigravity?.reserve ?? 5;
  const [agyReserve, setAgyReserve] = useState<number>(initialAgyReserve);
  const [agyTouched, setAgyTouched] = useState(false);

  useEffect(() => {
    if (agySetting.data && !agyTouched) {
      setAgyReserve(agySetting.data.reserve_percent);
    }
  }, [agySetting.data, agyTouched]);

  // Phone bottom sheet starts with Routing collapsed into one row.
  const [routingOpen, setRoutingOpen] = useState(!isPhone);
  useEffect(() => {
    setRoutingOpen(!isPhone);
  }, [isPhone]);

  const [error, setError] = useState<string | null>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const avatarRefs = useRef<(HTMLButtonElement | null)[]>([]);

  // Revoke object URL when preview changes or component unmounts.
  useEffect(() => {
    return () => {
      if (previewUrl) URL.revokeObjectURL(previewUrl);
    };
  }, [previewUrl]);

  const isDirty =
    display !== provider.display ||
    avatar !== initialAvatar ||
    color !== initialColor ||
    pendingFile !== null ||
    removeUploaded ||
    strategy !== provider.strategy ||
    gates.rpm !== provider.gates.rpm ||
    gates.concurrency !== provider.gates.concurrency ||
    gates.queue_wait_ms !== provider.gates.queue_wait_ms ||
    gates.min_interval_ms !== provider.gates.min_interval_ms ||
    (strategy === "sticky" && reserve !== (provider.gates.reserve_percent ?? 5)) ||
    (provider.kind === "openai-compat" && unknownModels !== initialUnknown) ||
    (provider.kind === "freepi" && autoAdOn !== autoAd) ||
    (isGemini && effort !== initialEffort) ||
    (isAgy && agyTouched && agyReserve !== initialAgyReserve);

  dirtyRef.current = isDirty;

  const save = useMutation({
    mutationFn: async () => {
      // 1. Upload or delete avatar file first if changed.
      if (pendingFile) {
        try {
          await providersApi.uploadAvatar(provider.id, pendingFile);
        } catch (err) {
          if (err instanceof ApiError && (err.status === 413 || err.status === 415)) {
            const msg =
              err.status === 413
                ? err.message || "Image is too large (max 256 KB)."
                : err.message || "Unsupported image format. Use PNG, JPG, or WebP.";
            setUploadError(msg);
          }
          throw err;
        }
      } else if (removeUploaded && initialAvatar === "upload" && avatar === "letter") {
        await providersApi.deleteAvatar(provider.id);
      }

      // 2. Patch provider profile + routing fields.
      const profileChanged = !pendingFile && (avatar !== initialAvatar || color !== initialColor);
      await providersApi.update(provider.id, {
        strategy,
        gates: {
          rpm: gates.rpm && gates.rpm > 0 ? gates.rpm : null,
          concurrency: gates.concurrency,
          queue_wait_ms: gates.queue_wait_ms,
          min_interval_ms: gates.min_interval_ms,
          ...(strategy === "sticky" ? { reserve_percent: reserve } : {}),
        },
        display: display.trim() || undefined,
        ...(profileChanged ? { profile: { avatar, color } } : {}),
        ...(provider.kind === "openai-compat" ? { unknown_models: unknownModels } : {}),
        ...(provider.kind === "freepi" ? { settings: { ...provider.settings, auto_ad: autoAdOn } } : {}),
        ...(isGemini ? { settings: { ...provider.settings, default_effort: effort } } : {}),
      });

      // 3. Save Antigravity reserve % via settings/agy if changed.
      if (isAgy && agyTouched && agyReserve !== initialAgyReserve) {
        await api.settings.put("agy", { reserve_percent: agyReserve });
      }
    },
    onSuccess: () => {
      dirtyRef.current = false;
      void qc.invalidateQueries({ queryKey: ["providers"] });
      if (isAgy) void qc.invalidateQueries({ queryKey: ["settings", "agy"] });
      onClose();
    },
  });

  function selectAvatarKind(next: AvatarKind) {
    setAvatar(next);
    setUploadError(null);
    if (next !== "upload") {
      if (previewUrl) URL.revokeObjectURL(previewUrl);
      setPreviewUrl(null);
      setPendingFile(null);
      if (initialAvatar === "upload" && next === "letter") {
        setRemoveUploaded(true);
      } else {
        setRemoveUploaded(false);
      }
    }
  }

  function handleShuffle() {
    const others = AVATAR_TEMPLATES.filter((t) => t.id !== avatar);
    const nextTemplate = others[Math.floor(Math.random() * others.length)] ?? AVATAR_TEMPLATES[0];
    const nextSwatch = AVATAR_COLORS[Math.floor(Math.random() * AVATAR_COLORS.length)];
    if (nextTemplate) selectAvatarKind(nextTemplate.id);
    if (nextSwatch) setColor(nextSwatch.hex);
  }

  function handleFileChange(e: ChangeEvent<HTMLInputElement>) {
    const file = e.target.files?.[0];
    // Reset input so choosing the same file again still fires onChange.
    e.target.value = "";
    if (!file) return;
    const validationErr = validateAvatarFile(file);
    if (validationErr) {
      setUploadError(validationErr);
      return;
    }
    setUploadError(null);
    setRemoveUploaded(false);
    setPendingFile(file);
    setAvatar("upload");
    if (previewUrl) URL.revokeObjectURL(previewUrl);
    setPreviewUrl(URL.createObjectURL(file));
  }

  function handleAvatarKeyDown(e: KeyboardEvent<HTMLButtonElement>, index: number) {
    let nextIdx: number | null = null;
    if (e.key === "ArrowRight") nextIdx = (index + 1) % GRID_AVATARS.length;
    else if (e.key === "ArrowLeft") nextIdx = (index - 1 + GRID_AVATARS.length) % GRID_AVATARS.length;
    else if (e.key === "ArrowDown") nextIdx = Math.min(GRID_AVATARS.length - 1, index + GRID_COLS);
    else if (e.key === "ArrowUp") nextIdx = Math.max(0, index - GRID_COLS);
    else if (e.key === "Home") nextIdx = 0;
    else if (e.key === "End") nextIdx = GRID_AVATARS.length - 1;
    if (nextIdx === null) return;
    e.preventDefault();
    const nextKind = GRID_AVATARS[nextIdx];
    if (nextKind) {
      selectAvatarKind(nextKind);
      avatarRefs.current[nextIdx]?.focus();
    }
  }

  function validateAndSave() {
    if (save.isPending) return;
    for (const [key, value] of Object.entries({
      // An empty RPM field (null) means "no limit", so only a typed number is checked.
      rpm: gates.rpm ?? 0,
      concurrency: gates.concurrency,
      queue_wait_ms: gates.queue_wait_ms,
      min_interval_ms: gates.min_interval_ms,
    })) {
      if (!Number.isFinite(value) || value < 0) {
        setError(`${GATE_LABEL[key as GateKey]} must be zero or more.`);
        setRoutingOpen(true);
        return;
      }
    }
    if (strategy === "sticky" && (!Number.isInteger(reserve) || reserve < 0 || reserve > 100)) {
      setError("Reserve must be a whole percent between 0 and 100.");
      setRoutingOpen(true);
      return;
    }
    if (isAgy && (!Number.isInteger(agyReserve) || agyReserve < 0 || agyReserve > 50)) {
      setError("agy reserve must be a whole percent between 0 and 50.");
      return;
    }
    setError(null);
    save.mutate();
  }

  function submit(e: FormEvent) {
    e.preventDefault();
    validateAndSave();
  }

  const previewProfile: ProviderProfile = {
    avatar,
    color,
    image_url: removeUploaded ? null : initialImageUrl,
  };
  const hasUploadedImage = avatar === "upload" && Boolean(previewUrl || (!removeUploaded && initialImageUrl));
  const activeGridIndex = Math.max(0, GRID_AVATARS.indexOf(avatar));
  const routingSummary = `${STRATEGY_LABEL[strategy]} · ${
    (gates.rpm ?? 0) > 0 ? `${gates.rpm} RPM` : `${gates.concurrency} parallel`
  }`;

  return (
    <form onSubmit={submit} noValidate className="flex flex-col gap-4">
      {/* Profile block on top */}
      <div className="flex flex-col gap-3.5 rounded-2xl border border-line bg-panel-2/60 p-3.5">
        <div className="flex items-center gap-3.5">
          <ProviderAvatar
            name={display.trim() || providerTitle(provider)}
            kind={provider.kind}
            profile={previewProfile}
            previewUrl={previewUrl}
            size={56}
          />
          <div className="min-w-0 flex-1">
            <Field label="Display name">
              {(ids) => (
                <TextInput
                  {...ids}
                  value={display}
                  onChange={(e) => setDisplay(e.target.value)}
                  autoComplete="off"
                />
              )}
            </Field>
          </div>
        </div>

        <div className="flex flex-col gap-2">
          <div className="flex items-center justify-between gap-2">
            <span className="text-[12.5px] font-medium text-fg-2">Avatar</span>
            <div className="flex items-center gap-1.5">
              {hasUploadedImage && (
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() => selectAvatarKind("letter")}
                  disabled={save.isPending}
                >
                  <Trash2 size={12} />
                  Remove image
                </Button>
              )}
              <Button size="sm" variant="ghost" onClick={handleShuffle} disabled={save.isPending}>
                <Shuffle size={12} />
                Shuffle
              </Button>
            </div>
          </div>

          <div role="radiogroup" aria-label="Avatar" className="grid grid-cols-7 gap-1.5">
            {GRID_AVATARS.map((kind, idx) => {
              const selected = avatar === kind;
              const label = avatarLabel(kind);
              return (
                // biome-ignore lint/a11y/useSemanticElements: custom visual avatar picker with roving-tabindex arrow navigation
                <button
                  key={kind}
                  ref={(el) => {
                    avatarRefs.current[idx] = el;
                  }}
                  type="button"
                  role="radio"
                  aria-checked={selected}
                  aria-label={label}
                  tabIndex={idx === activeGridIndex ? 0 : -1}
                  onClick={() => selectAvatarKind(kind)}
                  onKeyDown={(e) => handleAvatarKeyDown(e, idx)}
                  className={`grid place-items-center rounded-xl border p-1 transition-colors focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-lime ${
                    selected ? "border-lime bg-olive-tint" : "border-line bg-panel hover:border-line-2"
                  }`}
                >
                  <ProviderAvatar
                    name={display.trim() || providerTitle(provider)}
                    kind={provider.kind}
                    profile={{ avatar: kind, color, image_url: null }}
                    size={36}
                  />
                </button>
              );
            })}
            <button
              type="button"
              aria-label="Upload image"
              title="Upload PNG, JPG, or WebP (max 256 KB)"
              onClick={() => fileInputRef.current?.click()}
              disabled={save.isPending}
              className={`grid place-items-center rounded-xl border p-1 transition-colors focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-lime ${
                avatar === "upload"
                  ? "border-lime bg-olive-tint text-lime"
                  : "border-dashed border-line-2 bg-panel text-fg-3 hover:border-line-3 hover:text-fg"
              }`}
            >
              <Upload size={16} />
            </button>
            <input
              ref={fileInputRef}
              type="file"
              accept="image/png,image/jpeg,image/webp"
              aria-label="Upload avatar file"
              onChange={handleFileChange}
              className="hidden"
            />
          </div>

          {uploadError && (
            <p role="alert" className="rounded-xl bg-bad/10 px-3 py-1.5 text-xs text-bad">
              {uploadError}
            </p>
          )}
        </div>

        <div className="flex flex-col gap-1.5">
          <span className="text-[12.5px] font-medium text-fg-2">Color</span>
          <div role="radiogroup" aria-label="Avatar color" className="flex flex-wrap items-center gap-2">
            {AVATAR_COLORS.map((swatch) => {
              const selected = color?.toUpperCase() === swatch.hex.toUpperCase();
              return (
                // biome-ignore lint/a11y/useSemanticElements: custom visual color swatch picker
                <button
                  key={swatch.hex}
                  type="button"
                  role="radio"
                  aria-checked={selected}
                  aria-label={swatch.label}
                  onClick={() => setColor(swatch.hex)}
                  className={`size-6 rounded-full border-2 transition-transform hover:scale-110 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-lime ${
                    selected ? "border-fg ring-2 ring-lime/60" : "border-transparent"
                  }`}
                  style={{ backgroundColor: swatch.hex }}
                />
              );
            })}
          </div>
        </div>
      </div>

      {/* Antigravity reserve % (moved from Settings into Antigravity Configure) */}
      {isAgy && (
        <Field
          label="agy reserve (%)"
          hint="0–50. Quota kept back from the agy pool so interactive use doesn't starve."
        >
          {(ids) => (
            <TextInput
              {...ids}
              type="number"
              min={0}
              max={50}
              step={1}
              value={agyReserve}
              onChange={(e) => {
                setAgyReserve(Number(e.target.value));
                setAgyTouched(true);
              }}
              className="num sm:max-w-[160px]"
            />
          )}
        </Field>
      )}

      {/* Routing section — collapsible into one row on phone */}
      <div className="flex flex-col gap-3">
        {isPhone && (
          <button
            type="button"
            aria-expanded={routingOpen}
            onClick={() => setRoutingOpen((v) => !v)}
            className="flex items-center justify-between gap-2 rounded-xl border border-line bg-panel-2 px-3.5 py-2.5 text-left text-[13px] font-medium text-fg transition-colors hover:border-line-2"
          >
            <span className="min-w-0 truncate">
              Routing <span className="font-normal text-fg-3">· {routingSummary}</span>
            </span>
            {routingOpen ? (
              <ChevronDown size={15} className="shrink-0 text-fg-3" />
            ) : (
              <ChevronRight size={15} className="shrink-0 text-fg-3" />
            )}
          </button>
        )}

        {routingOpen && (
          <div className="flex flex-col gap-4">
            <Field label="Strategy" hint={STRATEGY_HINT[strategy]}>
              {(ids) => (
                <Select {...ids} value={strategy} onChange={(e) => setStrategy(e.target.value as Strategy)}>
                  {STRATEGIES.map((s) => (
                    <option key={s} value={s}>
                      {STRATEGY_LABEL[s]}
                    </option>
                  ))}
                </Select>
              )}
            </Field>

            <fieldset className="flex flex-col gap-3">
              <legend className="mb-1 text-[13px] font-medium">Gates</legend>
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                {(Object.keys(GATE_LABEL) as GateKey[]).map((key) => (
                  <Field key={key} label={GATE_LABEL[key]}>
                    {(ids) => (
                      <TextInput
                        {...ids}
                        type="number"
                        min={0}
                        step={1}
                        value={key === "rpm" ? (gates.rpm ?? "") : gates[key]}
                        placeholder={key === "rpm" ? "No limit" : undefined}
                        onChange={(e) => setGates((g) => ({ ...g, [key]: gateInput(key, e.target.value) }))}
                        className="num"
                      />
                    )}
                  </Field>
                ))}
              </div>
              {strategy === "sticky" && (
                <Field
                  label="Reserve %"
                  hint="Hand the account over once its lowest quota bucket drops to this percent."
                >
                  {(ids) => (
                    <TextInput
                      {...ids}
                      type="number"
                      min={0}
                      max={100}
                      step={1}
                      value={reserve}
                      onChange={(e) => setReserve(Number(e.target.value))}
                      className="num"
                    />
                  )}
                </Field>
              )}
            </fieldset>

            {provider.kind === "openai-compat" && (
              <div className="flex flex-col gap-[7px]">
                <span className="text-[13px] font-medium text-fg-2">Unknown models</span>
                <Segmented
                  ariaLabel="Unknown models"
                  surface="inset"
                  fullWidth
                  value={unknownModels}
                  onChange={setUnknownModels}
                  options={[
                    { value: "passthrough", label: "Passthrough" },
                    { value: "strict", label: "Strict 404" },
                  ]}
                />
              </div>
            )}

            {isGemini && (
              <Field
                label="Default effort"
                hint="Thinking level when a client sends no reasoning effort. A request's own effort or @think= still wins."
              >
                {(ids) => (
                  <Select {...ids} value={effort} onChange={(e) => setEffort(e.target.value as Effort)}>
                    {EFFORTS.map((level) => (
                      <option key={level} value={level}>
                        {EFFORT_LABEL[level]}
                      </option>
                    ))}
                  </Select>
                )}
              </Field>
            )}

            {provider.kind === "freepi" && (
              <div className="flex items-center justify-between gap-4 rounded-xl border border-line px-3 py-2.5">
                <div>
                  <p className="text-[13px] font-medium">Report ads</p>
                  <p className="text-xs text-fg-3">Send ad impressions for accounts that need them.</p>
                </div>
                <Toggle checked={autoAdOn} onChange={setAutoAdOn} label="Report ads" />
              </div>
            )}
          </div>
        )}
      </div>

      {error && (
        <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
          {error}
        </p>
      )}
      {save.isError && (
        <div
          role="alert"
          className="flex items-center justify-between gap-3 rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad"
        >
          <span className="min-w-0 flex-1">{errorText(save.error)}</span>
          <Button size="sm" variant="ghost" onClick={validateAndSave} disabled={save.isPending}>
            <RefreshCw size={12} />
            Retry
          </Button>
        </div>
      )}

      <div className="mt-1 flex justify-end gap-2">
        <Button variant="ghost" onClick={onRequestClose} disabled={save.isPending}>
          Cancel
        </Button>
        <Button variant="primary" type="submit" disabled={save.isPending} busy={save.isPending}>
          {save.isPending ? "Saving…" : "Save"}
        </Button>
      </div>
    </form>
  );
}
