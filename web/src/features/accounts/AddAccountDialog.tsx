import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowLeft, Check, Copy, ExternalLink, Eye, EyeOff, Loader2 } from "lucide-react";
import { type FormEvent, useEffect, useState } from "react";
import { api, type LoginStart, type NewAccount, type Provider } from "../../lib/api";
import { kindLabel } from "../../lib/entities";
import { loginPollQuery, providersQuery } from "../../lib/queries";
import { formatCountdown } from "../../lib/useNow";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { Field, TextInput } from "../../ui/Fields";
import { errorText } from "../../ui/States";
import { useCopy } from "../shell/clipboard";
import { GoogleStep } from "./GoogleStep";

type Step =
  | { kind: "choose" }
  | { kind: "key"; provider: string }
  | { kind: "login"; provider: string }
  | { kind: "google"; provider: "gemini" | "antigravity" }
  | { kind: "session"; start: LoginStart; restart: "login" | "google" };

export function AddAccountDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const qc = useQueryClient();
  const providers = useQuery({ ...providersQuery, enabled: open });
  const [step, setStep] = useState<Step>({ kind: "choose" });

  const compat = (providers.data ?? []).filter((p) => p.kind === "openai-compat");
  const label = (id: string): string => {
    const found: Provider | undefined = providers.data?.find((p) => p.id === id);
    return found ? found.display || found.id : kindLabel(id);
  };

  function close() {
    onClose();
    setTimeout(() => setStep({ kind: "choose" }), 200);
  }

  return (
    <Dialog open={open} onClose={close} title="Add account" width={600}>
      {step.kind === "choose" && (
        <ChooseStep
          compat={compat}
          onPick={(kind, provider) => setStep({ kind, provider })}
          onGoogle={(provider) => setStep({ kind: "google", provider })}
        />
      )}
      {step.kind === "key" && (
        <KeyStep
          provider={step.provider}
          providerLabel={label(step.provider)}
          onBack={() => setStep({ kind: "choose" })}
          onDone={() => {
            void qc.invalidateQueries({ queryKey: ["accounts"] });
            void qc.invalidateQueries({ queryKey: ["providers"] });
            close();
          }}
        />
      )}
      {step.kind === "login" && (
        <LoginStep
          provider={step.provider}
          providerLabel={label(step.provider)}
          onBack={() => setStep({ kind: "choose" })}
          onStarted={(start) => setStep({ kind: "session", start, restart: "login" })}
        />
      )}
      {step.kind === "google" && (
        <GoogleStep
          provider={step.provider}
          providerLabel={label(step.provider)}
          onBack={() => setStep({ kind: "choose" })}
          onStarted={(start) => setStep({ kind: "session", start, restart: "google" })}
          onDone={() => {
            void qc.invalidateQueries({ queryKey: ["accounts"] });
            void qc.invalidateQueries({ queryKey: ["providers"] });
            close();
          }}
        />
      )}
      {step.kind === "session" && (
        <SessionStep
          start={step.start}
          onRestart={() =>
            setStep(
              step.restart === "google"
                ? { kind: "google", provider: step.start.provider as "gemini" | "antigravity" }
                : { kind: "login", provider: step.start.provider },
            )
          }
          onDone={() => {
            void qc.invalidateQueries({ queryKey: ["accounts"] });
            void qc.invalidateQueries({ queryKey: ["providers"] });
            close();
          }}
        />
      )}
    </Dialog>
  );
}

function ChooseStep({
  compat,
  onPick,
  onGoogle,
}: {
  compat: Provider[];
  onPick: (kind: "key" | "login", provider: string) => void;
  onGoogle: (provider: "gemini" | "antigravity") => void;
}) {
  const option = (title: string, hint: string, onClick: () => void, icon: string) => (
    <button
      type="button"
      onClick={onClick}
      className="flex w-full items-center gap-3 rounded-xl border border-line px-3.5 py-3 text-left hover:border-line-2 hover:bg-panel-2"
    >
      <span className="grid size-9 shrink-0 place-items-center rounded-[10px] bg-raise text-xs font-semibold text-fg-2">
        {icon}
      </span>
      <span className="min-w-0">
        <span className="block text-[13px] font-semibold">{title}</span>
        <span className="block text-xs text-fg-3">{hint}</span>
      </span>
    </button>
  );

  return (
    <div className="flex flex-col gap-5">
      <section className="flex flex-col gap-2">
        <h3 className="text-[13px] font-medium text-fg-2">Sign in</h3>
        {option(
          "Gemini",
          "Login with Google in a Chrome window on the Mac, or paste cookies.",
          () => onGoogle("gemini"),
          "GM",
        )}
        {option(
          "Antigravity",
          "Login with Google, or paste a refresh-token JSON.",
          () => onGoogle("antigravity"),
          "AG",
        )}
        {option("FreePi", "Sign in with GitHub in your browser.", () => onPick("login", "freepi"), "FP")}
        {option(
          "freecode",
          "Approve a device code in your browser.",
          () => onPick("login", "freecode"),
          "FC",
        )}
      </section>
      <section className="flex flex-col gap-2">
        <h3 className="text-[13px] font-medium text-fg-2">API key</h3>
        {compat.map((p) => option(p.display || p.id, `Instance · ${p.id}`, () => onPick("key", p.id), "OC"))}
        {option("Command Code", "Paste a user_… API key.", () => onPick("key", "commandcode"), "CC")}
      </section>
    </div>
  );
}

function KeyStep({
  provider,
  providerLabel,
  onBack,
  onDone,
}: {
  provider: string;
  providerLabel: string;
  onBack: () => void;
  onDone: () => void;
}) {
  const [name, setName] = useState("");
  const [label, setLabel] = useState("");
  const [group, setGroup] = useState("");
  const [secret, setSecret] = useState("");
  const [plan, setPlan] = useState("");
  const [priority, setPriority] = useState(0);
  const [proxy, setProxy] = useState("");
  const [show, setShow] = useState(false);
  const [touched, setTouched] = useState(false);

  const create = useMutation({
    mutationFn: (body: NewAccount) => api.accounts.create(body),
    onSuccess: onDone,
  });
  const send = useOnce((body: NewAccount) => create.mutateAsync(body));

  const nameError = touched && !name.trim() ? "Name the account so you can tell it apart later." : null;
  const secretError = touched && !secret.trim() ? "Paste the API key." : null;

  function submit(e: FormEvent) {
    e.preventDefault();
    setTouched(true);
    if (!name.trim() || !secret.trim()) return;
    void send({
      provider,
      name: name.trim(),
      label: label.trim() || undefined,
      group: group.trim() || undefined,
      secret: secret.trim(),
      plan: plan.trim() || undefined,
      priority,
      proxy_url: proxy.trim() || undefined,
    });
  }

  return (
    <form onSubmit={submit} noValidate className="flex flex-col gap-4">
      <p className="text-[13px] text-fg-2">
        Add a <span className="font-semibold text-fg">{providerLabel}</span> account. The key is checked once
        before it is saved.
      </p>
      <div className="grid gap-3 sm:grid-cols-2">
        <Field label="Name" error={nameError ?? undefined}>
          {(ids) => (
            <TextInput {...ids} value={name} onChange={(e) => setName(e.target.value)} autoComplete="off" />
          )}
        </Field>
        <Field label="Label" hint="Optional, shown on the card.">
          {(ids) => (
            <TextInput {...ids} value={label} onChange={(e) => setLabel(e.target.value)} autoComplete="off" />
          )}
        </Field>
      </div>
      <Field label="API key" error={secretError ?? undefined}>
        {(ids) => (
          <div className="relative">
            <TextInput
              {...ids}
              type={show ? "text" : "password"}
              value={secret}
              onChange={(e) => setSecret(e.target.value)}
              className="pr-11 num"
              autoComplete="off"
              spellCheck={false}
              placeholder="user_…"
            />
            <button
              type="button"
              onClick={() => setShow((s) => !s)}
              aria-label={show ? "Hide API key" : "Show API key"}
              aria-pressed={show}
              className="absolute top-1/2 right-1.5 grid size-7 -translate-y-1/2 place-items-center rounded-lg text-fg-3 hover:text-fg"
            >
              {show ? <EyeOff size={15} /> : <Eye size={15} />}
            </button>
          </div>
        )}
      </Field>
      <div className="grid gap-3 sm:grid-cols-3">
        <Field label="Group" hint="Optional.">
          {(ids) => (
            <TextInput {...ids} value={group} onChange={(e) => setGroup(e.target.value)} autoComplete="off" />
          )}
        </Field>
        <Field label="Plan" hint="Optional.">
          {(ids) => (
            <TextInput {...ids} value={plan} onChange={(e) => setPlan(e.target.value)} autoComplete="off" />
          )}
        </Field>
        <Field label="Priority">
          {(ids) => (
            <TextInput
              {...ids}
              type="number"
              min={0}
              max={10}
              value={priority}
              onChange={(e) => setPriority(Math.max(0, Math.min(10, Number(e.target.value))))}
              className="num"
            />
          )}
        </Field>
      </div>
      <Field label="Proxy URL" hint="Optional. Requests for this account go through it.">
        {(ids) => (
          <TextInput
            {...ids}
            value={proxy}
            onChange={(e) => setProxy(e.target.value)}
            placeholder="socks5://127.0.0.1:1080"
            autoComplete="off"
            spellCheck={false}
          />
        )}
      </Field>

      {create.isError && (
        <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
          {errorText(create.error)}
        </p>
      )}

      <div className="mt-1 flex justify-between gap-2">
        <Button variant="ghost" onClick={onBack}>
          <ArrowLeft size={15} />
          Back
        </Button>
        <Button variant="primary" type="submit" disabled={create.isPending} busy={create.isPending}>
          {create.isPending ? "Checking key…" : "Add account"}
        </Button>
      </div>
    </form>
  );
}

function LoginStep({
  provider,
  providerLabel,
  onBack,
  onStarted,
}: {
  provider: string;
  providerLabel: string;
  onBack: () => void;
  onStarted: (start: LoginStart) => void;
}) {
  const [label, setLabel] = useState("");
  const [group, setGroup] = useState("");
  const [proxy, setProxy] = useState("");

  const start = useMutation({
    mutationFn: () =>
      api.loginFlows.start({
        provider,
        label: label.trim() || undefined,
        group: group.trim() || undefined,
        proxy_url: proxy.trim() || undefined,
      }),
    onSuccess: onStarted,
  });
  const send = useOnce(() => start.mutateAsync());

  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        void send();
      }}
      noValidate
      className="flex flex-col gap-4"
    >
      <p className="text-[13px] text-fg-2">
        Sign in to <span className="font-semibold text-fg">{providerLabel}</span>. OneBridge shows the code or
        link and waits for the provider.
      </p>
      <div className="grid gap-3 sm:grid-cols-2">
        <Field label="Label" hint="Optional, shown on the card.">
          {(ids) => (
            <TextInput {...ids} value={label} onChange={(e) => setLabel(e.target.value)} autoComplete="off" />
          )}
        </Field>
        <Field label="Group" hint="Optional.">
          {(ids) => (
            <TextInput {...ids} value={group} onChange={(e) => setGroup(e.target.value)} autoComplete="off" />
          )}
        </Field>
      </div>
      <Field label="Proxy URL" hint="Optional. Sign-in and requests use it.">
        {(ids) => (
          <TextInput
            {...ids}
            value={proxy}
            onChange={(e) => setProxy(e.target.value)}
            placeholder="socks5://127.0.0.1:1080"
            autoComplete="off"
            spellCheck={false}
          />
        )}
      </Field>
      {start.isError && (
        <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
          {errorText(start.error)}
        </p>
      )}
      <div className="mt-1 flex justify-between gap-2">
        <Button variant="ghost" onClick={onBack}>
          <ArrowLeft size={15} />
          Back
        </Button>
        <Button variant="primary" type="submit" disabled={start.isPending} busy={start.isPending}>
          {start.isPending ? "Starting…" : "Start sign-in"}
        </Button>
      </div>
    </form>
  );
}

function SessionStep({
  start,
  onRestart,
  onDone,
}: {
  start: LoginStart;
  onRestart: () => void;
  onDone: () => void;
}) {
  const qc = useQueryClient();
  const { state: copyState, copy } = useCopy();
  const [now, setNow] = useState(() => Date.now());
  const poll = useQuery({
    ...loginPollQuery(start.id, start.interval_ms),
    enabled: true,
  });
  const state = poll.data?.state ?? "pending";

  useEffect(() => {
    if (state !== "pending") return;
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, [state]);

  useEffect(() => {
    if (state === "done") {
      void qc.invalidateQueries({ queryKey: ["accounts"] });
      void qc.invalidateQueries({ queryKey: ["providers"] });
    }
  }, [state, qc]);

  const copyButton = (text: string, label: string) => (
    <Button size="sm" onClick={() => copy(text)} aria-label={label}>
      {copyState === "copied" ? <Check size={14} /> : <Copy size={14} />}
      <span aria-live="polite">{copyState === "copied" ? "Copied" : "Copy"}</span>
    </Button>
  );

  if (state === "done") {
    return (
      <div className="flex flex-col items-start gap-3">
        <p className="flex items-center gap-2 text-[15px] font-semibold text-ok">
          <Check size={17} /> Account added
        </p>
        <p className="text-[13px] text-fg-2">The account appears on the Accounts page with its quota.</p>
        <Button variant="primary" onClick={onDone}>
          Done
        </Button>
      </div>
    );
  }

  if (state === "failed" || state === "expired" || state === "cancelled") {
    return (
      <div className="flex flex-col items-start gap-3">
        <p className="text-[15px] font-semibold text-bad">
          {state === "expired"
            ? "This attempt expired"
            : state === "cancelled"
              ? "Sign-in was cancelled"
              : "Sign-in failed"}
        </p>
        <p className="text-[13px] text-fg-2">
          {poll.data?.error?.message ?? "Start again to get a new code or link."}
        </p>
        <div className="flex gap-2">
          <Button variant="primary" onClick={onRestart}>
            Try again
          </Button>
          <Button
            variant="ghost"
            onClick={() => {
              void api.loginFlows.cancel(start.id).catch(() => {});
              onDone();
            }}
          >
            Close
          </Button>
        </div>
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-4">
      {start.flow === "device_code" ? (
        <>
          <p className="text-[13px] text-fg-2">
            Open the verification page in your browser, then enter this code:
          </p>
          <div className="flex items-center gap-2 rounded-xl border border-line-2 bg-panel-2 p-2 pl-4">
            <code className="flex-1 text-lg font-semibold tracking-[0.15em] num">{start.user_code}</code>
            {copyButton(start.user_code ?? "", "Copy code")}
          </div>
          {start.verification_url && (
            <div className="flex flex-wrap items-center gap-2">
              <a
                href={start.verification_url}
                target="_blank"
                rel="noopener noreferrer"
                className="inline-flex h-8 items-center gap-1.5 rounded-[10px] bg-lime px-3 text-xs font-semibold text-ink hover:bg-lime-hover"
              >
                <ExternalLink size={14} />
                Open verification page
              </a>
              {copyButton(start.verification_url, "Copy verification link")}
            </div>
          )}
          {start.confirm_code && (
            <p className="text-xs text-fg-3">
              Confirm code <span className="font-medium text-fg-2 num">{start.confirm_code}</span> on the
              page.
            </p>
          )}
        </>
      ) : start.flow === "popup" ? (
        <>
          <p className="text-[13px] text-fg-2">
            A Chrome window opened on the machine running OneBridge. Sign in with Google there; the window
            closes by itself once the login is captured.
          </p>
          {start.message && (
            <p className="rounded-xl border border-line bg-panel-2 px-3 py-2 text-xs leading-relaxed text-fg-2">
              {start.message}
            </p>
          )}
        </>
      ) : (
        <>
          <p className="text-[13px] text-fg-2">
            Open the sign-in page in your browser and finish signing in with GitHub. This dialog updates by
            itself.
          </p>
          {start.connect_url && (
            <div className="flex flex-col gap-2">
              <a
                href={start.connect_url}
                target="_blank"
                rel="noopener noreferrer"
                className="inline-flex h-9 w-fit items-center gap-1.5 rounded-xl bg-lime px-3.5 text-[13px] font-semibold text-ink hover:bg-lime-hover"
              >
                <ExternalLink size={15} />
                Open sign-in page
              </a>
              <div className="flex items-center gap-2 rounded-xl border border-line-2 bg-panel-2 p-1.5 pl-3">
                <code className="min-w-0 flex-1 truncate text-xs text-fg-2 num" title={start.connect_url}>
                  {start.connect_url}
                </code>
                {copyButton(start.connect_url, "Copy sign-in link")}
              </div>
            </div>
          )}
        </>
      )}

      <div className="flex items-center gap-2 text-[13px] text-fg-2" role="status">
        <Loader2 size={15} className="animate-spin text-lime" />
        {start.flow === "popup" ? "Waiting for the Chrome window…" : "Waiting for the provider…"}
        <span className="ml-auto text-xs text-fg-3 num">
          expires in {formatCountdown(start.expires_at_ms, now)}
        </span>
      </div>

      {poll.isError && (
        <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
          {errorText(poll.error)}
        </p>
      )}

      <div className="flex justify-end gap-2">
        <Button
          variant="ghost"
          onClick={() => {
            void api.loginFlows.cancel(start.id).catch(() => {});
            onRestart();
          }}
        >
          Cancel
        </Button>
      </div>
    </div>
  );
}
