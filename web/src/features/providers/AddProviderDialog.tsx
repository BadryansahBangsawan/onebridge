import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Eye, EyeOff } from "lucide-react";
import { type FormEvent, useState } from "react";
import { api } from "../../lib/api";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { Field, Select, TextArea, TextInput } from "../../ui/Fields";
import { errorText } from "../../ui/States";
import { EMPTY_PROVIDER_FORM, type ProviderForm, toNewProvider, validateProviderForm } from "./form";

export function AddProviderDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const qc = useQueryClient();
  const [form, setForm] = useState<ProviderForm>(EMPTY_PROVIDER_FORM);
  const [touched, setTouched] = useState(false);
  const [showSecret, setShowSecret] = useState(false);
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
      width={600}
      footer={
        <>
          <Button variant="ghost" onClick={close}>
            Cancel
          </Button>
          <Button
            variant="primary"
            type="submit"
            form="add-provider"
            disabled={create.isPending}
            busy={create.isPending}
          >
            {create.isPending ? "Adding…" : "Add provider"}
          </Button>
        </>
      }
    >
      <form id="add-provider" onSubmit={submit} noValidate className="flex flex-col gap-4">
        <p className="text-[13px] leading-relaxed text-fg-2">
          Register any upstream that speaks the OpenAI Chat Completions API. It starts serving right away,
          without a restart.
        </p>

        <div className="grid gap-3 sm:grid-cols-2">
          <Field label="Instance id" error={errors.id} hint="Used in the endpoint and model ids.">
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
          <Field label="Display name" hint="Optional.">
            {(ids) => (
              <TextInput
                {...ids}
                value={form.display}
                onChange={(e) => set("display", e.target.value)}
                placeholder="Nexa AI"
                autoComplete="off"
              />
            )}
          </Field>
        </div>

        <Field label="Base URL" error={errors.base_url} hint="The OpenAI-compatible root, ending in /v1.">
          {(ids) => (
            <TextInput
              {...ids}
              value={form.base_url}
              onChange={(e) => set("base_url", e.target.value)}
              placeholder="https://api.nexa.ai/v1"
              inputMode="url"
              autoComplete="off"
              spellCheck={false}
            />
          )}
        </Field>

        <div className="grid gap-3 sm:grid-cols-2">
          <Field label="Authentication">
            {(ids) => (
              <Select
                {...ids}
                value={form.auth}
                onChange={(e) => set("auth", e.target.value as ProviderForm["auth"])}
              >
                <option value="bearer">Bearer token</option>
                <option value="header">Custom header</option>
                <option value="none">None</option>
              </Select>
            )}
          </Field>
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
        </div>

        {form.auth !== "none" && (
          <Field
            label="Secret"
            error={errors.secret}
            hint="Stored encrypted; only the last 4 characters show later."
          >
            {(ids) => (
              <div className="relative">
                <TextInput
                  {...ids}
                  type={showSecret ? "text" : "password"}
                  value={form.secret}
                  onChange={(e) => set("secret", e.target.value)}
                  className="pr-11 num"
                  autoComplete="off"
                  spellCheck={false}
                />
                <button
                  type="button"
                  onClick={() => setShowSecret((s) => !s)}
                  aria-label={showSecret ? "Hide secret" : "Show secret"}
                  aria-pressed={showSecret}
                  className="absolute top-1/2 right-1.5 grid size-7 -translate-y-1/2 place-items-center rounded-lg text-fg-3 hover:text-fg"
                >
                  {showSecret ? <EyeOff size={15} /> : <Eye size={15} />}
                </button>
              </div>
            )}
          </Field>
        )}

        <Field label="Extra headers" error={errors.headers} hint="Optional. One Name: value per line.">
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

        <div className="grid gap-3 sm:grid-cols-2">
          <Field label="Models">
            {(ids) => (
              <Select
                {...ids}
                value={form.model_source}
                onChange={(e) => set("model_source", e.target.value as ProviderForm["model_source"])}
              >
                <option value="fetch">Fetch from upstream</option>
                <option value="static">List them myself</option>
              </Select>
            )}
          </Field>
          {form.model_source === "static" && (
            <Field label="Model ids" error={errors.models} hint="One per line.">
              {(ids) => (
                <TextArea
                  {...ids}
                  value={form.models}
                  onChange={(e) => set("models", e.target.value)}
                  rows={2}
                  placeholder={"model-a\nmodel-b"}
                  spellCheck={false}
                  className="num"
                />
              )}
            </Field>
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
