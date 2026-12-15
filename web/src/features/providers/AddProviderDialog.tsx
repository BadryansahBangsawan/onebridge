import { useMutation, useQueryClient } from "@tanstack/react-query";
import {
  Activity,
  AlertCircle,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Eye,
  EyeOff,
  Globe,
  KeyRound,
  Loader2,
} from "lucide-react";
import { type FormEvent, useState } from "react";
import { ApiError } from "../../lib/api";
import { formatMs } from "../../lib/entities";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { Field, TextArea, TextInput } from "../../ui/Fields";
import { Segmented } from "../../ui/Segmented";
import { errorText } from "../../ui/States";
import { useDiscardGuard } from "../../ui/useDiscardGuard";
import { providersApi, type TestConnectionResponse } from "./api";
import { EMPTY_PROVIDER_FORM, type ProviderForm, toNewProvider, validateProviderForm } from "./form";

export function AddProviderDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const qc = useQueryClient();
  const [form, setForm] = useState<ProviderForm>(EMPTY_PROVIDER_FORM);
  const [touched, setTouched] = useState(false);
  const [showSecret, setShowSecret] = useState(false);
  const [showExtra, setShowExtra] = useState(false);
  const [testResult, setTestResult] = useState<TestConnectionResponse | null>(null);
  const [testUnsupported, setTestUnsupported] = useState(false);
  const errors = touched ? validateProviderForm(form) : {};
  const dirty = (Object.keys(EMPTY_PROVIDER_FORM) as (keyof ProviderForm)[]).some(
    (key) => form[key] !== EMPTY_PROVIDER_FORM[key],
  );
  const { guard, dialog } = useDiscardGuard(dirty);

  const create = useMutation({
    mutationFn: () => providersApi.create(toNewProvider(form)),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["providers"] });
      void qc.invalidateQueries({ queryKey: ["models"] });
      close();
    },
  });
  const send = useOnce(() => create.mutateAsync());

  const testConn = useMutation({
    mutationFn: () => providersApi.testConnection(toNewProvider(form)),
    onMutate: () => {
      setTestResult(null);
      setTestUnsupported(false);
    },
    onSuccess: (res) => setTestResult(res),
    onError: (err) => {
      if (err instanceof ApiError && err.status === 404) {
        setTestUnsupported(true);
      }
    },
  });

  const set = <K extends keyof ProviderForm>(key: K, value: ProviderForm[K]) => {
    setForm((f) => ({ ...f, [key]: value }));
    setTestResult(null);
    setTestUnsupported(false);
  };

  function close() {
    onClose();
    setTimeout(() => {
      setForm(EMPTY_PROVIDER_FORM);
      setTouched(false);
      setShowSecret(false);
      setShowExtra(false);
      setTestResult(null);
      setTestUnsupported(false);
      create.reset();
      testConn.reset();
    }, 200);
  }

  function requestClose() {
    guard(close);
  }

  function runTest() {
    setTouched(true);
    if (Object.keys(validateProviderForm(form)).length > 0) return;
    testConn.mutate();
  }

  function submit(e: FormEvent) {
    e.preventDefault();
    setTouched(true);
    if (Object.keys(validateProviderForm(form)).length > 0) return;
    void send();
  }

  const samplePreview = testResult?.sample_models.slice(0, 3) ?? [];
  const moreModels = Math.max(0, (testResult?.models_found ?? 0) - samplePreview.length);

  return (
    <>
      <Dialog
        open={open}
        onClose={requestClose}
        title="Add custom provider"
        subtitle="Register any OpenAI-compatible bridge or endpoint — no binary rebuild needed."
        width={620}
        footerLeft={
          <Button
            variant="secondary"
            onClick={runTest}
            disabled={testConn.isPending || create.isPending}
            busy={testConn.isPending}
            className="h-10 rounded-[12px] bg-panel-2 px-4 text-[13px]"
          >
            {testConn.isPending ? <Loader2 size={14} className="animate-spin" /> : <Activity size={14} />}
            {testConn.isPending ? "Testing…" : "Test connection"}
          </Button>
        }
        footer={
          <>
            <Button
              variant="secondary"
              onClick={requestClose}
              className="h-10 rounded-[12px] bg-panel-2 px-4 text-sm"
            >
              Cancel
            </Button>
            <Button
              variant="primary"
              type="submit"
              form="add-provider"
              disabled={create.isPending}
              busy={create.isPending}
              className="h-10 rounded-[12px] px-5 text-sm"
            >
              {create.isPending ? "Adding…" : "Add provider"}
            </Button>
          </>
        }
      >
        <form id="add-provider" onSubmit={submit} noValidate className="flex flex-col gap-4">
          <div className="grid grid-cols-1 gap-3.5 sm:grid-cols-2">
            <Field label="Display name">
              {(ids) => (
                <TextInput
                  {...ids}
                  value={form.display}
                  onChange={(e) => set("display", e.target.value)}
                  placeholder="Nexa"
                  autoComplete="off"
                />
              )}
            </Field>
            <Field label="Model prefix / slug" error={errors.id}>
              {(ids) => (
                <TextInput
                  {...ids}
                  value={form.id}
                  onChange={(e) => set("id", e.target.value.toLowerCase())}
                  placeholder="nexa"
                  autoComplete="off"
                  spellCheck={false}
                  className="font-mono"
                />
              )}
            </Field>
          </div>

          <Field label="Base URL" error={errors.base_url}>
            {(ids) => (
              <div className="relative">
                <Globe
                  size={15}
                  className="pointer-events-none absolute top-1/2 left-3.5 -translate-y-1/2 text-fg-3"
                />
                <TextInput
                  {...ids}
                  value={form.base_url}
                  onChange={(e) => set("base_url", e.target.value)}
                  placeholder="https://api.nexa.dev/v1"
                  inputMode="url"
                  className="pl-10 font-mono"
                  autoComplete="off"
                  spellCheck={false}
                />
              </div>
            )}
          </Field>

          <div className="flex flex-col gap-[7px]">
            <span className="text-[13px] font-medium text-fg-2">Authentication</span>
            <Segmented
              ariaLabel="Authentication"
              surface="inset"
              fullWidth
              value={form.auth}
              onChange={(auth) => set("auth", auth)}
              options={[
                { value: "bearer", label: "Bearer key" },
                { value: "header", label: "Custom header" },
                { value: "none", label: "None" },
              ]}
            />
          </div>

          {form.auth === "header" && (
            <Field label="Header name" error={errors.auth_header}>
              {(ids) => (
                <TextInput
                  {...ids}
                  value={form.auth_header}
                  onChange={(e) => set("auth_header", e.target.value)}
                  placeholder="X-Api-Key"
                  autoComplete="off"
                  spellCheck={false}
                />
              )}
            </Field>
          )}

          {form.auth !== "none" && (
            <Field
              label="API key (sealed with AES-256-GCM)"
              error={errors.secret}
              hint="Optional. Leave empty to give each account its own key."
            >
              {(ids) => (
                <div className="relative">
                  <KeyRound
                    size={14}
                    className="pointer-events-none absolute top-1/2 left-3.5 -translate-y-1/2 text-fg-3"
                  />
                  <TextInput
                    {...ids}
                    type={showSecret ? "text" : "password"}
                    value={form.secret}
                    onChange={(e) => set("secret", e.target.value)}
                    className="pr-11 pl-10 font-mono num"
                    placeholder="sk-…"
                    autoComplete="off"
                    spellCheck={false}
                  />
                  <button
                    type="button"
                    onClick={() => setShowSecret((s) => !s)}
                    aria-label={showSecret ? "Hide API key" : "Show API key"}
                    aria-pressed={showSecret}
                    className="absolute top-1/2 right-2 grid size-7 -translate-y-1/2 place-items-center rounded-lg text-fg-3 hover:text-fg"
                  >
                    {showSecret ? <EyeOff size={15} /> : <Eye size={15} />}
                  </button>
                </div>
              )}
            </Field>
          )}

          <div className="grid grid-cols-1 gap-3.5 sm:grid-cols-2">
            <div className="flex flex-col gap-[7px]">
              <span className="text-[13px] font-medium text-fg-2">Model catalog source</span>
              <Segmented
                ariaLabel="Model catalog source"
                surface="inset"
                fullWidth
                value={form.model_source}
                onChange={(model_source) => set("model_source", model_source)}
                options={[
                  { value: "fetch", label: "GET /models" },
                  { value: "static", label: "Manual list" },
                ]}
              />
            </div>

            <div className="flex flex-col gap-[7px]">
              <span className="text-[13px] font-medium text-fg-2">Unknown models</span>
              <Segmented
                ariaLabel="Unknown models"
                surface="inset"
                fullWidth
                value={form.unknown_models}
                onChange={(unknown_models) => set("unknown_models", unknown_models)}
                options={[
                  { value: "passthrough", label: "Passthrough" },
                  { value: "strict", label: "Strict 404" },
                ]}
              />
            </div>
          </div>

          {form.model_source === "static" && (
            <Field label="Model ids" error={errors.models} hint="One per line.">
              {(ids) => (
                <TextArea
                  {...ids}
                  value={form.models}
                  onChange={(e) => set("models", e.target.value)}
                  rows={3}
                  placeholder={"coder-2\ncoder-2-mini"}
                  spellCheck={false}
                  className="font-mono num"
                />
              )}
            </Field>
          )}

          {testResult && (
            <div
              role={testResult.ok ? "status" : "alert"}
              className={`flex items-start gap-3 rounded-xl border px-4 py-3 ${
                testResult.ok ? "border-ok/30 bg-ok/[0.08]" : "border-bad/30 bg-bad/10"
              }`}
            >
              {testResult.ok ? (
                <CheckCircle2 size={18} className="mt-0.5 shrink-0 text-ok" />
              ) : (
                <AlertCircle size={18} className="mt-0.5 shrink-0 text-bad" />
              )}
              <div className="min-w-0 flex-1">
                <p className={`text-[13.5px] font-semibold ${testResult.ok ? "text-fg" : "text-bad"}`}>
                  {testResult.ok
                    ? `Connected · ${testResult.models_found} ${testResult.models_found === 1 ? "model" : "models"} discovered`
                    : testResult.error || "Connection test failed"}
                </p>
                {testResult.ok && (
                  <p className="mt-0.5 truncate font-mono text-xs text-fg-2 num">
                    {samplePreview.length > 0 ? samplePreview.join(", ") : "No sample models returned"}
                    {moreModels > 0 ? ` + ${moreModels} more` : ""}
                    {` · ${formatMs(testResult.latency_ms)}`}
                  </p>
                )}
              </div>
            </div>
          )}

          {testUnsupported && (
            <p
              role="status"
              className="rounded-xl border border-line-2 bg-panel-2 px-3.5 py-2.5 text-xs text-fg-2"
            >
              Connection pre-test isn&apos;t supported on this host version yet. You can still add the
              provider.
            </p>
          )}

          {testConn.isError && !testUnsupported && (
            <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
              {errorText(testConn.error)}
            </p>
          )}

          <div className="flex flex-col gap-3">
            <button
              type="button"
              aria-expanded={showExtra}
              onClick={() => setShowExtra((v) => !v)}
              className="inline-flex w-fit items-center gap-1.5 text-[12.5px] font-medium text-fg-3 transition-colors hover:text-fg"
            >
              {showExtra ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
              Egress proxy, RPM / concurrency limits, and extra headers
            </button>
            {showExtra && (
              <div className="flex flex-col gap-3 rounded-[14px] border border-line-2 bg-panel-2/60 p-3.5">
                <Field label="Egress proxy URL" hint="Optional SOCKS5 or HTTP proxy for this provider.">
                  {(ids) => (
                    <TextInput
                      {...ids}
                      value={form.proxy_url}
                      onChange={(e) => set("proxy_url", e.target.value)}
                      placeholder="socks5://127.0.0.1:1080"
                      spellCheck={false}
                      className="font-mono"
                    />
                  )}
                </Field>
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <Field label="RPM limit" error={errors.rpm}>
                    {(ids) => (
                      <TextInput
                        {...ids}
                        type="number"
                        min={0}
                        step={1}
                        value={form.rpm}
                        onChange={(e) => set("rpm", e.target.value)}
                        placeholder="60"
                        className="num"
                      />
                    )}
                  </Field>
                  <Field label="Concurrency limit" error={errors.concurrency}>
                    {(ids) => (
                      <TextInput
                        {...ids}
                        type="number"
                        min={0}
                        step={1}
                        value={form.concurrency}
                        onChange={(e) => set("concurrency", e.target.value)}
                        placeholder="4"
                        className="num"
                      />
                    )}
                  </Field>
                </div>
                <Field
                  label="Custom headers"
                  error={errors.headers}
                  hint="Optional. One Name: value per line."
                >
                  {(ids) => (
                    <TextArea
                      {...ids}
                      value={form.headers}
                      onChange={(e) => set("headers", e.target.value)}
                      rows={2}
                      placeholder="X-Org: acme"
                      spellCheck={false}
                      className="font-mono num"
                    />
                  )}
                </Field>
              </div>
            )}
          </div>

          {create.isError && (
            <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
              {errorText(create.error)}
            </p>
          )}
        </form>
      </Dialog>
      {dialog}
    </>
  );
}
