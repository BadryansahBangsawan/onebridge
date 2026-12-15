import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Plus, Server, Trash2 } from "lucide-react";
import { type FormEvent, useState } from "react";
import { api, type NewPeer, type Peer, type PeerTest } from "../../lib/api";
import { maskHint } from "../../lib/entities";
import { formatAgo } from "../../lib/format";
import { peersQuery } from "../../lib/queries";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import { Dialog } from "../../ui/Dialog";
import { Field, TextInput } from "../../ui/Fields";
import { Pill, type Tone } from "../../ui/Pill";
import { Empty, errorText, Skeleton } from "../../ui/States";
import { useDiscardGuard } from "../../ui/useDiscardGuard";
import { peerUrlError, transportText } from "./form";
import { LoadError, Section } from "./Section";

const STATUS_TONE: Record<Peer["status"], Tone> = { ok: "ok", down: "bad", unknown: "neutral" };
const STATUS_LABEL: Record<Peer["status"], string> = {
  ok: "Reachable",
  down: "Down",
  unknown: "Not checked",
};

export function PeersSection() {
  const peers = useQuery(peersQuery);
  const qc = useQueryClient();
  const [adding, setAdding] = useState(false);
  const [deleting, setDeleting] = useState<Peer | null>(null);

  const remove = useMutation({
    mutationFn: (id: string) => api.peers.remove(id),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["peers"] }),
  });

  return (
    <Section
      id="peers"
      title="Peers"
      description="Other OneBridge hosts this dashboard can switch to. The admin key is sealed and shown only by its last four characters."
      headerAction={
        <Button variant="primary" size="sm" onClick={() => setAdding(true)}>
          <Plus size={14} />
          Add peer
        </Button>
      }
    >
      {peers.isPending && <Skeleton className="h-20" />}
      {peers.isError && (
        <LoadError error={peers.error} onRetry={() => peers.refetch()} retrying={peers.isFetching} />
      )}
      {peers.data && peers.data.length === 0 && (
        <Empty
          icon={<Server size={20} />}
          title="No peers yet"
          action={
            <Button variant="primary" size="sm" onClick={() => setAdding(true)}>
              Add peer
            </Button>
          }
        >
          Add your Mac or bbserver to switch hosts from the sidebar.
        </Empty>
      )}

      {peers.data && peers.data.length > 0 && (
        <ul className="flex flex-col gap-2.5" aria-label="Peers">
          {peers.data.map((p) => (
            <PeerRow key={p.id} peer={p} onDelete={() => setDeleting(p)} />
          ))}
        </ul>
      )}

      <AddPeerDialog
        key={adding ? "open" : "closed"}
        open={adding}
        onClose={() => setAdding(false)}
        onSaved={() => {
          setAdding(false);
          void qc.invalidateQueries({ queryKey: ["peers"] });
          void qc.invalidateQueries({ queryKey: ["capabilities"] });
        }}
      />

      <ConfirmDialog
        open={deleting !== null}
        onClose={() => setDeleting(null)}
        title="Delete peer?"
        body={
          <>
            <span className="font-semibold">{deleting?.name}</span> (
            <span className="num">{deleting?.url}</span>) disappears from the host switcher. The other host
            keeps running.
          </>
        }
        confirmLabel="Delete peer"
        onConfirm={() => remove.mutateAsync(deleting?.id ?? "")}
      />
    </Section>
  );
}

function PeerRow({ peer, onDelete }: { peer: Peer; onDelete: () => void }) {
  const qc = useQueryClient();
  const test = useMutation<PeerTest>({
    mutationFn: () => api.peers.test(peer.id),
    onSettled: () => void qc.invalidateQueries({ queryKey: ["peers"] }),
  });
  return (
    <li className="rounded-[13px] border border-line bg-panel-2/60 px-4 py-3">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <p className="flex flex-wrap items-center gap-2">
            <span className="text-[13.5px] font-semibold text-fg">{peer.name}</span>
            <Pill tone={STATUS_TONE[peer.status]}>{STATUS_LABEL[peer.status]}</Pill>
            {peer.cf_client_id_set && (
              <span className="rounded-md bg-raise px-1.5 py-0.5 text-[11px] text-fg-3">
                Cloudflare Access
              </span>
            )}
          </p>
          <p className="mt-1 truncate font-mono text-xs text-fg-3 num" title={peer.url}>
            {peer.url}
          </p>
          <p className="mt-0.5 text-xs text-fg-3">
            key {maskHint(peer.admin_key_hint)} ·{" "}
            {peer.last_seen_ms ? `last seen ${formatAgo(peer.last_seen_ms)}` : "never seen"}
          </p>
        </div>
        <div className="flex items-center gap-2">
          <Button size="sm" onClick={() => test.mutate()} disabled={test.isPending} busy={test.isPending}>
            {test.isPending ? "Testing…" : "Test peer"}
          </Button>
          <Button size="sm" variant="ghost" aria-label={`Delete peer ${peer.name}`} onClick={onDelete}>
            <Trash2 size={14} />
          </Button>
        </div>
      </div>
      {test.data && (
        <p
          role="status"
          title={test.data.ok ? undefined : test.data.error}
          className={`mt-2 rounded-lg px-2.5 py-1.5 text-xs ${test.data.ok ? "bg-ok/10 text-ok" : "bg-bad/10 text-bad"}`}
        >
          {test.data.ok
            ? `Peer answered in ${test.data.latency_ms ?? "?"} ms.`
            : transportText(test.data.error)}
        </p>
      )}
      {test.isError && (
        <p role="alert" className="mt-2 rounded-lg bg-bad/10 px-2.5 py-1.5 text-xs text-bad">
          {errorText(test.error)}
        </p>
      )}
    </li>
  );
}

function AddPeerDialog({
  open,
  onClose,
  onSaved,
}: {
  open: boolean;
  onClose: () => void;
  onSaved: () => void;
}) {
  const [draft, setDraft] = useState({
    name: "",
    url: "",
    admin_key: "",
    cf_client_id: "",
    cf_client_secret: "",
  });
  const [attempted, setAttempted] = useState(false);
  const dirty = Object.values(draft).some((value) => value.trim() !== "");
  const { guard, dialog: discardDialog } = useDiscardGuard(dirty);
  const urlError = peerUrlError(draft.url);
  const nameError = draft.name.trim() ? null : "Give the peer a name.";
  const keyError = draft.admin_key.trim() ? null : "Paste the peer's admin key.";
  const invalid = !!urlError || !!nameError || !!keyError;

  const create = useMutation({
    mutationFn: (body: NewPeer) => api.peers.create(body),
    onSuccess: onSaved,
  });
  const send = useOnce((body: NewPeer) => create.mutateAsync(body));

  const save = (e?: FormEvent) => {
    e?.preventDefault();
    setAttempted(true);
    if (invalid) return;
    const body: NewPeer = {
      name: draft.name.trim(),
      url: draft.url.trim(),
      admin_key: draft.admin_key.trim(),
    };
    if (draft.cf_client_id.trim()) body.cf_client_id = draft.cf_client_id.trim();
    if (draft.cf_client_secret.trim()) body.cf_client_secret = draft.cf_client_secret.trim();
    void send(body);
  };

  return (
    <>
      <Dialog
        open={open}
        onClose={() => guard(onClose)}
        title="Add peer"
        width={560}
        footer={
          <>
            <Button variant="ghost" onClick={() => guard(onClose)} disabled={create.isPending}>
              Cancel
            </Button>
            <Button
              variant="primary"
              type="submit"
              form="add-peer-form"
              disabled={create.isPending}
              busy={create.isPending}
            >
              {create.isPending ? "Adding…" : "Add peer"}
            </Button>
          </>
        }
      >
        <form id="add-peer-form" onSubmit={save} noValidate className="flex flex-col gap-4">
          <Field label="Name" error={attempted ? (nameError ?? undefined) : undefined}>
            {({ id, described, invalid: bad }) => (
              <TextInput
                id={id}
                described={described}
                invalid={bad}
                value={draft.name}
                onChange={(e) => setDraft({ ...draft, name: e.target.value })}
                placeholder="bbserver"
                autoComplete="off"
              />
            )}
          </Field>
          <Field
            label="Dashboard URL"
            error={attempted ? (urlError ?? undefined) : undefined}
            hint="https://, or plain http:// only for a loopback address."
          >
            {({ id, described, invalid: bad }) => (
              <TextInput
                id={id}
                described={described}
                invalid={bad}
                value={draft.url}
                onChange={(e) => setDraft({ ...draft, url: e.target.value })}
                placeholder="https://onebridge.badry.engineer"
                spellCheck={false}
                autoComplete="off"
                inputMode="url"
              />
            )}
          </Field>
          <Field
            label="Admin key"
            error={attempted ? (keyError ?? undefined) : undefined}
            hint="Sent as a bearer token; sealed at rest."
          >
            {({ id, described, invalid: bad }) => (
              <TextInput
                id={id}
                described={described}
                invalid={bad}
                type="password"
                value={draft.admin_key}
                onChange={(e) => setDraft({ ...draft, admin_key: e.target.value })}
                autoComplete="new-password"
                spellCheck={false}
              />
            )}
          </Field>
          <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
            <Field label="Cloudflare client id" hint="Optional service token.">
              {({ id }) => (
                <TextInput
                  id={id}
                  value={draft.cf_client_id}
                  onChange={(e) => setDraft({ ...draft, cf_client_id: e.target.value })}
                  autoComplete="off"
                  spellCheck={false}
                />
              )}
            </Field>
            <Field label="Cloudflare client secret" hint="Optional; write-only.">
              {({ id }) => (
                <TextInput
                  id={id}
                  type="password"
                  value={draft.cf_client_secret}
                  onChange={(e) => setDraft({ ...draft, cf_client_secret: e.target.value })}
                  autoComplete="new-password"
                  spellCheck={false}
                />
              )}
            </Field>
          </div>

          {create.isError && (
            <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
              Couldn't add the peer. {errorText(create.error)}
            </p>
          )}
        </form>
      </Dialog>
      {discardDialog}
    </>
  );
}
