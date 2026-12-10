import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Check, Copy, TriangleAlert } from "lucide-react";
import { type FormEvent, useId, useState } from "react";
import { api, type CreatedKey } from "../../lib/api";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { errorText } from "../../ui/States";
import { useCopy } from "../shell/clipboard";
import { ModelAccessField, useModelAccess } from "./ModelAccessField";
import { type ScopeForm, toScopes } from "./scopes";

const EMPTY: ScopeForm = { pool: true, mcp: false, mcpAdmin: false, groups: "" };

export function CreateKeyDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const qc = useQueryClient();
  const [name, setName] = useState("");
  const [scopes, setScopes] = useState<ScopeForm>(EMPTY);
  const [touched, setTouched] = useState(false);
  const [created, setCreated] = useState<CreatedKey | null>(null);
  const access = useModelAccess();
  const { state: copyState, copy } = useCopy();
  const ids = { name: useId(), nameErr: useId(), scopeErr: useId(), groups: useId() };

  const create = useMutation({
    mutationFn: (allowed: string[]) => api.keys.create(name.trim(), toScopes(scopes), allowed),
    onSuccess: (res) => {
      setCreated(res);
      void qc.invalidateQueries({ queryKey: ["keys"] });
    },
  });

  const send = useOnce((allowed: string[]) => create.mutateAsync(allowed));

  const nameError = touched && !name.trim() ? "Give the key a name so you can tell it apart later." : null;
  const scopeError = touched && toScopes(scopes).length === 0 ? "Pick at least one scope." : null;

  function close() {
    onClose();
    // Reset after the close animation so the token never flashes back into an empty form.
    setTimeout(() => {
      setName("");
      setScopes(EMPTY);
      access.reset([]);
      setTouched(false);
      setCreated(null);
      create.reset();
    }, 200);
  }

  function submit(e: FormEvent) {
    e.preventDefault();
    setTouched(true);
    // A pattern still typed in the box is part of the key; a refused one stops the send.
    const allowed = access.flush();
    if (!name.trim() || toScopes(scopes).length === 0 || allowed === null) return;
    void send(allowed);
  }

  if (created) {
    return (
      <Dialog
        open={open}
        onClose={close}
        title="Key created"
        footer={
          <Button variant="primary" onClick={close}>
            Done
          </Button>
        }
      >
        <p className="flex items-start gap-2 text-[13px] text-warn">
          <TriangleAlert size={15} className="mt-0.5 shrink-0" />
          Copy it now. OneBridge stores only a hash, so this is the only time the key is shown.
        </p>
        <div className="mt-4 flex items-center gap-2 rounded-xl border border-line-2 bg-panel-2 p-1.5 pl-3">
          <code className="min-w-0 flex-1 truncate text-[13px] num" title={created.token}>
            {created.token}
          </code>
          <Button size="sm" variant="primary" onClick={() => copy(created.token)}>
            {copyState === "copied" ? <Check size={14} /> : <Copy size={14} />}
            <span aria-live="polite">{copyState === "copied" ? "Copied" : "Copy"}</span>
          </Button>
        </div>
      </Dialog>
    );
  }

  const check = (key: "pool" | "mcp" | "mcpAdmin", label: string, hint: string) => (
    <label className="flex cursor-pointer items-start gap-3 rounded-xl border border-line px-3 py-2.5 hover:border-line-2 has-[:checked]:border-lime/40 has-[:checked]:bg-lime/[0.04]">
      <input
        type="checkbox"
        checked={scopes[key]}
        onChange={(e) => setScopes((s) => ({ ...s, [key]: e.target.checked }))}
        className="mt-0.5 size-4 accent-[#d4ff3a]"
        aria-describedby={scopeError ? ids.scopeErr : undefined}
      />
      <span>
        <span className="block text-[13px] font-medium">{label}</span>
        <span className="block text-xs text-fg-3">{hint}</span>
      </span>
    </label>
  );

  return (
    <Dialog
      open={open}
      onClose={close}
      title="New API key"
      footer={
        <>
          <Button variant="ghost" onClick={close}>
            Cancel
          </Button>
          <Button
            variant="primary"
            type="submit"
            form="create-key"
            disabled={create.isPending}
            busy={create.isPending}
          >
            {create.isPending ? "Creating…" : "Create key"}
          </Button>
        </>
      }
    >
      <form id="create-key" onSubmit={submit} noValidate className="flex flex-col gap-5">
        <div className="flex flex-col gap-1.5">
          <label htmlFor={ids.name} className="text-[13px] font-medium">
            Name
          </label>
          <input
            id={ids.name}
            value={name}
            onChange={(e) => setName(e.target.value)}
            maxLength={64}
            autoComplete="off"
            placeholder="e.g. 9router on bbserver"
            aria-invalid={!!nameError}
            aria-describedby={nameError ? ids.nameErr : undefined}
            className="h-10 rounded-xl border border-line-2 bg-panel-2 px-3 text-sm placeholder:text-fg-3 focus:border-lime/50 focus:outline-none aria-[invalid=true]:border-bad/60"
          />
          {nameError && (
            <p id={ids.nameErr} className="text-xs text-bad">
              {nameError}
            </p>
          )}
        </div>
        <fieldset className="flex flex-col gap-2">
          <legend className="mb-1.5 text-[13px] font-medium">Scopes</legend>
          {check("pool", "Pool", "Chat and models through every enabled account.")}
          <div className="flex flex-col gap-1.5 rounded-xl border border-line px-3 py-2.5">
            <label htmlFor={ids.groups} className="text-[13px] font-medium">
              Groups
            </label>
            <input
              id={ids.groups}
              value={scopes.groups}
              onChange={(e) => setScopes((s) => ({ ...s, groups: e.target.value }))}
              placeholder="Comma separated, e.g. work, personal"
              autoComplete="off"
              className="h-9 rounded-[10px] border border-line-2 bg-panel-2 px-3 text-[13px] placeholder:text-fg-3 focus:border-lime/50 focus:outline-none"
            />
          </div>
          {check("mcp", "MCP", "Read-only MCP tools: status, quotas, logs.")}
          {check("mcpAdmin", "MCP admin", "MCP tools that change accounts and settings.")}
          {scopeError && (
            <p id={ids.scopeErr} className="text-xs text-bad">
              {scopeError}
            </p>
          )}
        </fieldset>
        <ModelAccessField access={access} active={open} />
        {create.isError && (
          <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
            {errorText(create.error)}
          </p>
        )}
      </form>
    </Dialog>
  );
}
