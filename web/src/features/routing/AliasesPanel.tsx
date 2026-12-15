import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Plus, Route, Search, Trash2 } from "lucide-react";
import { type FormEvent, useState } from "react";
import { type Alias, type AliasKind, ApiError, api, type NewAlias, type Provider } from "../../lib/api";
import { aliasesQuery, autoProfilesQuery, combosQuery, modelsQuery, providersQuery } from "../../lib/queries";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import { Dialog } from "../../ui/Dialog";
import { Field, Select, TextInput } from "../../ui/Fields";
import { Pill } from "../../ui/Pill";
import { Empty, ErrorState, errorText, Skeleton } from "../../ui/States";
import { useDiscardGuard } from "../../ui/useDiscardGuard";
import { aliasBody, aliasErrors, aliasTargetGone, canDeleteAlias, EMPTY_ALIAS } from "./alias";

export function AliasesPanel() {
  const aliases = useQuery(aliasesQuery);
  const providers = useQuery(providersQuery);
  const models = useQuery(modelsQuery);
  const combos = useQuery(combosQuery);
  const autoProfiles = useQuery(autoProfilesQuery);
  const qc = useQueryClient();
  const [adding, setAdding] = useState(false);
  const [deleting, setDeleting] = useState<Alias | null>(null);
  const [search, setSearch] = useState("");

  const remove = useMutation({
    mutationFn: (id: string) => api.aliases.remove(id),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["aliases"] }),
  });

  const all = aliases.data ?? [];
  const catalogReady =
    models.data !== undefined &&
    providers.data !== undefined &&
    combos.data !== undefined &&
    autoProfiles.data !== undefined;
  const catalog = {
    models: models.data ?? [],
    providers: providers.data ?? [],
    combos: combos.data ?? [],
    autoProfiles: autoProfiles.data ?? [],
    aliases: all,
  };
  const needle = search.trim().toLowerCase();
  const filtered = needle
    ? all.filter(
        (a) =>
          a.from.toLowerCase().includes(needle) ||
          a.to.toLowerCase().includes(needle) ||
          (a.provider ?? "").toLowerCase().includes(needle),
      )
    : all;

  return (
    <>
      <div className="mb-4 flex flex-wrap items-center justify-between gap-3">
        <p className="text-[13px] text-fg-2">
          Legacy prefixes and model aliases keep existing 9Router, omp, and client configs working on{" "}
          <span className="font-mono text-fg">/v1</span>. Seed aliases are read-only.
        </p>
        <div className="flex items-center gap-2">
          {all.length > 0 && (
            <label className="relative flex w-[200px] items-center">
              <Search size={13} className="pointer-events-none absolute left-3 text-fg-3" />
              <span className="sr-only">Filter aliases</span>
              <input
                type="search"
                value={search}
                onChange={(e) => setSearch(e.target.value)}
                placeholder="Filter aliases…"
                className="h-8 w-full rounded-[10px] border border-line bg-panel pr-3 pl-8 text-xs placeholder:text-fg-3 focus:border-lime/50 focus:outline-none"
              />
            </label>
          )}
          <Button variant="primary" size="sm" onClick={() => setAdding(true)}>
            <Plus size={14} />
            Add alias
          </Button>
        </div>
      </div>

      {aliases.isPending && (
        <div className="flex flex-col gap-2" role="status" aria-label="Loading aliases">
          {[0, 1, 2, 3].map((i) => (
            <Skeleton key={i} className="h-12" />
          ))}
        </div>
      )}

      {aliases.isError && (
        <section className="panel">
          <ErrorState error={aliases.error} onRetry={() => aliases.refetch()} retrying={aliases.isFetching} />
        </section>
      )}

      {aliases.data && all.length === 0 && (
        <section className="panel">
          <Empty
            icon={<Route size={20} />}
            title="No aliases yet"
            action={
              <Button variant="primary" size="sm" onClick={() => setAdding(true)}>
                Add alias
              </Button>
            }
          >
            Old model ids keep working once an alias points them at a current model.
          </Empty>
        </section>
      )}

      {all.length > 0 && filtered.length === 0 && (
        <section className="panel">
          <Empty
            icon={<Search size={20} />}
            title="No aliases match"
            action={
              <Button size="sm" onClick={() => setSearch("")}>
                Clear filter
              </Button>
            }
          >
            Try another prefix, model id, or provider name.
          </Empty>
        </section>
      )}

      {filtered.length > 0 && (
        <section className="panel overflow-hidden" aria-label="Aliases">
          <div className="hidden grid-cols-[minmax(0,1fr)_96px_120px_76px_44px] gap-3 border-b border-line px-5 py-3 text-xs text-fg-3 md:grid">
            <span>Alias</span>
            <span>Kind</span>
            <span>Provider</span>
            <span>Source</span>
            <span className="sr-only">Actions</span>
          </div>
          <ul>
            {filtered.map((a) => {
              const gone = catalogReady && aliasTargetGone(a, catalog);
              return (
                <li
                  key={a.id}
                  className="flex flex-wrap items-center gap-3 border-b border-line/70 px-5 py-3 last:border-b-0 md:grid md:grid-cols-[minmax(0,1fr)_96px_120px_76px_44px]"
                >
                  <p className="flex min-w-0 flex-[1_0_100%] items-baseline gap-2 md:flex-none">
                    <span className="truncate font-mono text-[13px] text-fg-2 num" title={a.from}>
                      {a.from}
                    </span>
                    <span aria-hidden className="text-fg-4">
                      →
                    </span>
                    <span
                      className={`truncate font-mono text-[13px] font-semibold num ${
                        gone ? "text-bad line-through" : "text-fg"
                      }`}
                      title={gone ? "This target is not in the catalog" : a.to}
                    >
                      {a.to}
                    </span>
                    {gone && (
                      <span
                        className="shrink-0 rounded border border-bad/40 bg-bad/20 px-1.5 py-0.5 text-[10px] font-bold tracking-wide text-bad uppercase"
                        title="This target is not in the catalog"
                      >
                        GONE
                      </span>
                    )}
                  </p>
                  <Pill tone="neutral" dot={false}>
                    {a.kind === "model" ? "Model" : "Prefix"}
                  </Pill>
                  <span className="font-mono text-xs text-fg-3 num">{a.provider ?? "—"}</span>
                  <Pill tone={a.source === "seed" ? "neutral" : "ok"} dot={false}>
                    {a.source === "seed" ? "Seed" : "User"}
                  </Pill>
                  <div className="ml-auto md:ml-0 md:text-right">
                    {canDeleteAlias(a) ? (
                      <Button
                        size="sm"
                        variant="ghost"
                        aria-label={`Delete alias ${a.from}`}
                        onClick={() => setDeleting(a)}
                      >
                        <Trash2 size={14} />
                      </Button>
                    ) : (
                      <span className="text-[11px] text-fg-3" title="Seed aliases ship with OneBridge">
                        fixed
                      </span>
                    )}
                  </div>
                </li>
              );
            })}
          </ul>
        </section>
      )}

      <AddAliasDialog
        key={adding ? "open" : "closed"}
        open={adding}
        providers={providers.data ?? []}
        existing={all}
        onClose={() => setAdding(false)}
        onSaved={() => {
          setAdding(false);
          void qc.invalidateQueries({ queryKey: ["aliases"] });
        }}
      />

      <ConfirmDialog
        open={deleting !== null}
        onClose={() => setDeleting(null)}
        title="Delete alias?"
        body={
          <>
            <span className="font-mono num">{deleting?.from}</span> stops resolving to{" "}
            <span className="font-mono num">{deleting?.to}</span>.
          </>
        }
        confirmLabel="Delete alias"
        onConfirm={() => remove.mutateAsync(deleting?.id ?? "")}
      />
    </>
  );
}

function AddAliasDialog({
  open,
  providers,
  existing,
  onClose,
  onSaved,
}: {
  open: boolean;
  providers: Provider[];
  existing: Alias[];
  onClose: () => void;
  onSaved: () => void;
}) {
  const [draft, setDraft] = useState(EMPTY_ALIAS);
  const [touched, setTouched] = useState(false);
  const errors = aliasErrors(draft, existing);
  const dirty =
    draft.kind !== EMPTY_ALIAS.kind ||
    draft.provider !== EMPTY_ALIAS.provider ||
    draft.from !== EMPTY_ALIAS.from ||
    draft.to !== EMPTY_ALIAS.to;
  const discard = useDiscardGuard(dirty);

  function requestClose() {
    discard.guard(() => {
      create.reset();
      setDraft(EMPTY_ALIAS);
      setTouched(false);
      onClose();
    });
  }

  const create = useMutation({
    mutationFn: (body: NewAlias) => api.aliases.create(body),
    onSuccess: onSaved,
  });
  const send = useOnce((body: NewAlias) => create.mutateAsync(body));

  const duplicate = create.error instanceof ApiError && create.error.code === "alias_exists";

  function submit(e: FormEvent) {
    e.preventDefault();
    setTouched(true);
    if (!errors.from && !errors.to) void send(aliasBody(draft));
  }

  return (
    <>
      <Dialog
        open={open}
        onClose={requestClose}
        title="Add alias"
        width={520}
        footer={
          <>
            <Button variant="ghost" onClick={requestClose} disabled={create.isPending}>
              Cancel
            </Button>
            <Button
              variant="primary"
              type="submit"
              form="add-alias-form"
              disabled={create.isPending}
              busy={create.isPending}
            >
              {create.isPending ? "Saving…" : "Add alias"}
            </Button>
          </>
        }
      >
        <form id="add-alias-form" onSubmit={submit} noValidate className="flex flex-col gap-4">
          <Field
            label="Kind"
            hint="Model aliases map one model id to another; prefix aliases map a namespace."
          >
            {({ id }) => (
              <Select
                id={id}
                value={draft.kind}
                onChange={(e) => setDraft({ ...draft, kind: e.target.value as AliasKind })}
              >
                <option value="model">Model id</option>
                <option value="prefix">Prefix</option>
              </Select>
            )}
          </Field>

          <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
            <Field
              label="From"
              error={touched ? errors.from : undefined}
              hint={draft.kind === "prefix" ? "e.g. gsb/" : "e.g. deepseek-v4.1-flash-10-17"}
            >
              {({ id, described, invalid }) => (
                <TextInput
                  id={id}
                  described={described}
                  invalid={invalid}
                  value={draft.from}
                  onChange={(e) => {
                    setDraft({ ...draft, from: e.target.value });
                    create.reset();
                  }}
                  autoComplete="off"
                  spellCheck={false}
                  placeholder={draft.kind === "prefix" ? "fpi/" : "old-model-id"}
                  className="font-mono"
                />
              )}
            </Field>
            <Field label="To" error={touched ? errors.to : undefined} hint="The current id or provider.">
              {({ id, described, invalid }) => (
                <TextInput
                  id={id}
                  described={described}
                  invalid={invalid}
                  value={draft.to}
                  onChange={(e) => {
                    setDraft({ ...draft, to: e.target.value });
                    create.reset();
                  }}
                  autoComplete="off"
                  spellCheck={false}
                  placeholder="freepi/deepseek-v4.1-flash"
                  className="font-mono"
                />
              )}
            </Field>
          </div>

          <Field
            label="Provider (optional)"
            hint="Only some prefix aliases need it; the server can infer it."
          >
            {({ id }) => (
              <>
                <TextInput
                  id={id}
                  list={`${id}-providers`}
                  value={draft.provider}
                  onChange={(e) => setDraft({ ...draft, provider: e.target.value })}
                  autoComplete="off"
                  spellCheck={false}
                  placeholder="gemini"
                />
                <datalist id={`${id}-providers`}>
                  {providers.map((p) => (
                    <option key={p.id} value={p.kind} />
                  ))}
                </datalist>
              </>
            )}
          </Field>

          {duplicate && (
            <p role="alert" className="rounded-xl bg-warn/10 px-3 py-2 text-[13px] text-warn">
              An alias for this id already exists. Delete the user alias first.
            </p>
          )}
          {create.isError && !duplicate && (
            <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
              {errorText(create.error)}
            </p>
          )}
        </form>
      </Dialog>
      {discard.dialog}
    </>
  );
}
