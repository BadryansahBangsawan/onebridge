import { useMutation, useQueryClient } from "@tanstack/react-query";
import { ChevronDown, ChevronRight, Eye, EyeOff, Globe, KeyRound } from "lucide-react";
import { type FormEvent, useState } from "react";
import { api } from "../../lib/api";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { Field, TextArea, TextInput } from "../../ui/Fields";
import { Segmented } from "../../ui/Segmented";
import { errorText } from "../../ui/States";
import { EMPTY_PROVIDER_FORM, type ProviderForm, toNewProvider, validateProviderForm } from "./form";

export function AddProviderDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const qc = useQueryClient();
  const [form, setForm] = useState<ProviderForm>(EMPTY_PROVIDER_FORM);
  const [touched, setTouched] = useState(false);
  const [showSecret, setShowSecret] = useState(false);
  const [showExtra, setShowExtra] = useState(false);
  const errors = touched ? validateProviderForm(form) : {};

  const create = useMutation({
    mutationFn: () => api.providers.create(toNewProvider(form)),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["providers"] });
      void qc.invalidateQueries({ queryKey: ["models"] });
      close();
    },
  });
  const send = useOnce(() => create.mutateAsync());

  const set = <K extends keyof ProviderForm>(key: K, value: ProviderForm[K]) =>
    setForm((f) => ({ ...f, [key]: value }));

  function close() {
    onClose();
    setTimeout(() => {
      setForm(EMPTY_PROVIDER_FORM);
      setTouched(false);
      setShowSecret(false);
      setShowExtra(false);
      create.reset();
    }, 200);
  }

  function submit(e: FormEvent) {
    e.preventDefault();
    setTouched(true);
    if (Object.keys(validateProviderForm(form)).length > 0) return;
    void send();
  }

  return (
    <Dialog
      open={open}
      onClose={close}
      title="Add provider"
      subtitle="Any OpenAI-compatible endpoint. No rebuild needed."
      width={600}
      footer={
        <>
          <Button variant="secondary" onClick={close} className="h-10 rounded-[12px] bg-panel-2 px-4 text-sm">
            Cancel
          </Button>
          <Button
            variant="primary"
            type="submit"
            form="add-provider"
            disabled={create.isPending}
            busy={create.isPending}
            className="h-10 rounded-[12px] px-4 text-sm"
          >
            {create.isPending ? "Adding…" : "Add provider"}
          </Button>
        </>
      }
    >
      <form id="add-provider" onSubmit={submit} noValidate className="flex flex-col gap-[18px]">
        <div className="grid gap-3 sm:grid-cols-2">
          <Field label="Name">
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
          <Field label="Model prefix" error={errors.id}>
            {(ids) => (
              <TextInput
                {...ids}
                value={form.id}
                onChange={(e) => set("id", e.target.value.toLowerCase())}
                placeholder="nexa"
                autoComplete="off"
                spellCheck={false}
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
                className="pl-10"
                autoComplete="off"
                spellCheck={false}
              />
            </div>
          )}
        </Field>

        <div className="flex flex-col gap-[7px]">
          <span className="text-[13px] font-medium text-fg-2">Auth</span>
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
          <Field label="API key" error={errors.secret}>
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
                  className="pr-11 pl-10 num"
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

        <div className="flex flex-col gap-[7px]">
          <span className="text-[13px] font-medium text-fg-2">Models from</span>
          <Segmented
            ariaLabel="Model source"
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
                className="num"
              />
            )}
          </Field>
        )}

        <div className="flex flex-col gap-3">
          <button
            type="button"
            onClick={() => setShowExtra((v) => !v)}
            className="inline-flex w-fit items-center gap-1.5 text-[13px] font-medium text-fg-2 transition-colors hover:text-fg"
          >
            {showExtra ? (
              <ChevronDown size={14} className="text-fg-3" />
            ) : (
              <ChevronRight size={14} className="text-fg-3" />
            )}
            Extra headers
          </button>
          {showExtra && (
            <div className="rounded-[14px] border border-line-2 bg-panel-2/60 p-3.5">
              <Field label="Custom headers" error={errors.headers} hint="Optional. One Name: value per line.">
                {(ids) => (
                  <TextArea
                    {...ids}
                    value={form.headers}
                    onChange={(e) => set("headers", e.target.value)}
                    rows={2}
                    placeholder="X-Org: acme"
                    spellCheck={false}
                    className="num"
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
  );
}
