import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AppWindow,
  Check,
  ChevronDown,
  ChevronRight,
  Cookie,
  Copy,
  ExternalLink,
  Eye,
  EyeOff,
  FileCode2,
  KeyRound,
  Loader2,
} from "lucide-react";
import { type FormEvent, useEffect, useState } from "react";
import { api, type LoginStart, type NewAccount } from "../../lib/api";
import { kindLabel } from "../../lib/entities";
import { loginPollQuery, providersQuery } from "../../lib/queries";
import { formatCountdown } from "../../lib/useNow";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { Field, TextArea, TextInput } from "../../ui/Fields";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { errorText } from "../../ui/States";
import { useCopy } from "../shell/clipboard";
import { useShell } from "../shell/ShellContext";
import { antigravityPasteError, geminiPasteError } from "./paste";

type Method = "browser" | "paste" | "login" | "apikey";

interface ProviderChoice {
  id: string;
  kind: string;
  label: string;
  accentBorder: string;
  accentBg: string;
  accentIcon: string;
  accentRadio: string;
}

const DEFAULT_CHOICE: ProviderChoice = {
  id: "gemini",
  kind: "gemini",
  label: "Gemini",
  accentBorder: "border-[1.5px] border-lime",
  accentBg: "bg-olive-tint",
  accentIcon: "bg-lime/12 text-lime",
  accentRadio: "border-[6px] border-lime",
};

const BUILTIN_CHOICES: ProviderChoice[] = [
  DEFAULT_CHOICE,
  {
    id: "freepi",
    kind: "freepi",
    label: "FreePi",
    accentBorder: "border-[1.5px] border-[#2dd4bf]",
    accentBg: "bg-[#2dd4bf]/[0.08]",
    accentIcon: "bg-[#2dd4bf]/12 text-[#2dd4bf]",
    accentRadio: "border-[6px] border-[#2dd4bf]",
  },
  {
    id: "freecode",
    kind: "freecode",
    label: "freecode",
    accentBorder: "border-[1.5px] border-[#f472b6]",
    accentBg: "bg-[#f472b6]/[0.08]",
    accentIcon: "bg-[#f472b6]/12 text-[#f472b6]",
    accentRadio: "border-[6px] border-[#f472b6]",
  },
  {
    id: "antigravity",
    kind: "antigravity",
    label: "agy",
    accentBorder: "border-[1.5px] border-lime",
    accentBg: "bg-olive-tint",
    accentIcon: "bg-lime/12 text-lime",
    accentRadio: "border-[6px] border-lime",
  },
  {
    id: "commandcode",
    kind: "commandcode",
    label: "Command Code",
    accentBorder: "border-[1.5px] border-[#fb923c]",
    accentBg: "bg-[#fb923c]/[0.08]",
    accentIcon: "bg-[#fb923c]/12 text-[#fb923c]",
    accentRadio: "border-[6px] border-[#fb923c]",
  },
];

export function AddAccountDialog({
  open,
  initialProvider,
  onClose,
}: {
  open: boolean;
  initialProvider?: string;
  onClose: () => void;
}) {
  const qc = useQueryClient();
  const { caps } = useShell();
  const providers = useQuery({ ...providersQuery, enabled: open });
  const compat = (providers.data ?? []).filter((p) => p.kind === "openai-compat");

  const choices: ProviderChoice[] = [
    ...BUILTIN_CHOICES,
    ...compat.map((p) => ({
      id: p.id,
      kind: p.kind,
      label: p.display || p.id,
      accentBorder: "border-[1.5px] border-lime",
      accentBg: "bg-olive-tint",
      accentIcon: "bg-lime/12 text-lime",
      accentRadio: "border-[6px] border-lime",
    })),
  ];

  const [provider, setProvider] = useState(initialProvider || "gemini");
  const [method, setMethod] = useState<Method>("browser");
  const [name, setName] = useState("");
  const [group, setGroup] = useState("");
  const [label, setLabel] = useState("");
  const [secret, setSecret] = useState("");
  const [paste, setPaste] = useState("");
  const [proxy, setProxy] = useState("");
  const [priority, setPriority] = useState(0);
  const [showKey, setShowKey] = useState(false);
  const [showAdvanced, setShowAdvanced] = useState(false);
  const [touched, setTouched] = useState(false);
  const [session, setSession] = useState<LoginStart | null>(null);

  useEffect(() => {
    if (!open) return;
    const target = initialProvider || "gemini";
    setProvider(target);
    if (target === "gemini" || target === "antigravity") {
      setMethod(caps.browser_login ? "browser" : "paste");
    } else if (target === "freepi" || target === "freecode") {
      setMethod("login");
    } else {
      setMethod("apikey");
    }
    setSession(null);
    setTouched(false);
  }, [caps.browser_login, initialProvider, open]);

  function selectProvider(next: string) {
    setProvider(next);
    setTouched(false);
    if (next === "gemini" || next === "antigravity") {
      setMethod(caps.browser_login ? "browser" : "paste");
    } else if (next === "freepi" || next === "freecode") {
      setMethod("login");
    } else {
      setMethod("apikey");
    }
  }

  function close() {
    onClose();
    setTimeout(() => {
      setSession(null);
      setName("");
      setGroup("");
      setLabel("");
      setSecret("");
      setPaste("");
      setProxy("");
      setTouched(false);
    }, 200);
  }

  const invalidate = () => {
    void qc.invalidateQueries({ queryKey: ["accounts"] });
    void qc.invalidateQueries({ queryKey: ["providers"] });
  };

  const startLogin = useMutation({
    mutationFn: () =>
      api.loginFlows.start({
        provider,
        label: label.trim() || name.trim() || undefined,
        group: group.trim() || undefined,
        proxy_url: proxy.trim() || undefined,
      }),
    onSuccess: (s) => setSession(s),
  });
  const launchFlow = useOnce(() => startLogin.mutateAsync());

  const createAccount = useMutation({
    mutationFn: (body: NewAccount) => api.accounts.create(body),
    onSuccess: () => {
      invalidate();
      close();
    },
  });
  const saveAccount = useOnce((body: NewAccount) => createAccount.mutateAsync(body));

  const choice = choices.find((c) => c.id === provider) ?? DEFAULT_CHOICE;
  const isGoogle = provider === "gemini" || provider === "antigravity";
  const isFlow = provider === "freepi" || provider === "freecode";
  const isKey = !isGoogle && !isFlow;

  const pasteError =
    touched && method === "paste"
      ? provider === "gemini"
        ? geminiPasteError(paste)
        : antigravityPasteError(paste)
      : null;
  const nameError =
    touched && (method === "paste" || method === "apikey") && !name.trim()
      ? "Name the account so you can tell it apart later."
      : null;
  const keyError = touched && method === "apikey" && !secret.trim() ? "Paste the API key." : null;

  function submit(e: FormEvent) {
    e.preventDefault();
    if (method === "browser" || method === "login") {
      void launchFlow();
      return;
    }
    setTouched(true);
    const trimmedName = name.trim();
    if (!trimmedName) return;
    if (method === "apikey") {
      if (!secret.trim()) return;
      void saveAccount({
        provider,
        name: trimmedName,
        label: label.trim() || undefined,
        group: group.trim() || undefined,
        secret: secret.trim(),
        priority,
        proxy_url: proxy.trim() || undefined,
      });
      return;
    }
    if (method === "paste") {
      const err = provider === "gemini" ? geminiPasteError(paste) : antigravityPasteError(paste);
      if (err) return;
      void saveAccount({
        provider,
        name: trimmedName,
        label: label.trim() || undefined,
        group: group.trim() || undefined,
        secret: paste.trim(),
        priority,
        proxy_url: proxy.trim() || undefined,
      });
    }
  }

  const busy = startLogin.isPending || createAccount.isPending;

  const formFooter = session ? undefined : (
    <>
      <Button variant="secondary" onClick={close} className="h-10 rounded-[12px] bg-panel-2 px-4 text-sm">
        Cancel
      </Button>
      <Button
        variant="primary"
        type="submit"
        form="add-account-form"
        disabled={busy || (method === "browser" && !caps.browser_login)}
        busy={busy}
        className="h-10 rounded-[12px] px-4 text-sm"
      >
        {method === "browser" ? (
          <>
            <ExternalLink size={15} />
            {startLogin.isPending ? "Opening…" : "Launch browser"}
          </>
        ) : method === "login" ? (
          <>
            <ExternalLink size={15} />
            {startLogin.isPending ? "Starting…" : `Sign in to ${kindLabel(provider)}`}
          </>
        ) : createAccount.isPending ? (
          "Checking…"
        ) : (
          "Add account"
        )}
      </Button>
    </>
  );

  return (
    <Dialog open={open} onClose={close} title="Add account" width={600} footer={formFooter}>
      {session ? (
        <SessionStep
          start={session}
          onRestart={() => setSession(null)}
          onDone={() => {
            invalidate();
            close();
          }}
        />
      ) : (
        <form id="add-account-form" onSubmit={submit} noValidate className="flex flex-col gap-5">
          <div className="grid grid-cols-3 gap-2 sm:grid-cols-5">
            {choices.slice(0, 5).map((item) => {
              const active = item.id === provider;
              return (
                <button
                  key={item.id}
                  type="button"
                  onClick={() => selectProvider(item.id)}
                  className={`flex h-[74px] flex-col items-center justify-center gap-1.5 rounded-[16px] border px-1.5 text-center transition-colors ${
                    active
                      ? `${item.accentBorder} ${item.accentBg}`
                      : "border-line-2 bg-panel-2 hover:border-line-3"
                  }`}
                >
                  <ProviderLogo kind={item.kind} name={item.label} size={30} />
                  <span className="max-w-full truncate text-[11.5px] font-semibold tracking-[-0.01em] text-fg">
                    {item.label}
                  </span>
                </button>
              );
            })}
          </div>

          {choices.length > 5 && (
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-xs font-medium text-fg-3">Custom:</span>
              {choices.slice(5).map((item) => {
                const active = item.id === provider;
                return (
                  <button
                    key={item.id}
                    type="button"
                    onClick={() => selectProvider(item.id)}
                    className={`inline-flex items-center gap-1.5 rounded-[10px] border px-2.5 py-1 text-xs font-medium transition-colors ${
                      active
                        ? "border-lime bg-olive-tint text-fg"
                        : "border-line-2 bg-panel-2 text-fg-2 hover:border-line-3"
                    }`}
                  >
                    <ProviderLogo kind={item.kind} name={item.label} size={18} />
                    {item.label}
                  </button>
                );
              })}
            </div>
          )}

          {isGoogle && (
            <div className="flex flex-col gap-2">
              <MethodCard
                selected={method === "browser"}
                onSelect={() => setMethod("browser")}
                accentBorder={choice.accentBorder}
                accentBg={choice.accentBg}
                accentIcon={choice.accentIcon}
                accentRadio={choice.accentRadio}
                icon={<AppWindow size={18} />}
                title="Isolated browser"
                badge="Recommended"
                description={
                  caps.browser_login
                    ? "Opens a clean browser window and saves the session once you sign in."
                    : "Requires running the dashboard on the Mac host to open Chrome."
                }
              />
              <MethodCard
                selected={method === "paste"}
                onSelect={() => setMethod("paste")}
                accentBorder={choice.accentBorder}
                accentBg={choice.accentBg}
                accentIcon={choice.accentIcon}
                accentRadio={choice.accentRadio}
                icon={<Cookie size={18} />}
                title={provider === "gemini" ? "Paste cookies" : "Paste refresh-token JSON"}
                description={
                  provider === "gemini"
                    ? "From an Incognito window. Close it without signing out."
                    : "JSON containing refresh_token from Antigravity login."
                }
              />
            </div>
          )}

          {isFlow && (
            <div className="flex flex-col gap-2">
              <MethodCard
                selected
                onSelect={() => setMethod("login")}
                accentBorder={choice.accentBorder}
                accentBg={choice.accentBg}
                accentIcon={choice.accentIcon}
                accentRadio={choice.accentRadio}
                icon={provider === "freepi" ? <ExternalLink size={18} /> : <FileCode2 size={18} />}
                title={provider === "freepi" ? "Sign in with GitHub" : "Device code sign-in"}
                badge="Recommended"
                description={
                  provider === "freepi"
                    ? "OneBridge provides a verification link and waits for completion."
                    : "Approve a short verification code in your browser."
                }
              />
            </div>
          )}

          {isKey && (
            <div className="flex flex-col gap-2">
              <MethodCard
                selected
                onSelect={() => setMethod("apikey")}
                accentBorder={choice.accentBorder}
                accentBg={choice.accentBg}
                accentIcon={choice.accentIcon}
                accentRadio={choice.accentRadio}
                icon={<KeyRound size={18} />}
                title="API key"
                badge="Recommended"
                description={
                  provider === "commandcode"
                    ? "Keys start with user_. Paste one from commandcode.ai."
                    : `Paste an API key for ${choice.label}. Checked once before saving.`
                }
              />
            </div>
          )}

          {method === "apikey" && (
            <Field label="API key" error={keyError ?? undefined}>
              {(ids) => (
                <div className="relative">
                  <TextInput
                    {...ids}
                    type={showKey ? "text" : "password"}
                    value={secret}
                    onChange={(e) => setSecret(e.target.value)}
                    className="pr-11 num"
                    autoComplete="off"
                    spellCheck={false}
                    placeholder={provider === "commandcode" ? "user_…" : "sk-…"}
                  />
                  <button
                    type="button"
                    onClick={() => setShowKey((s) => !s)}
                    aria-label={showKey ? "Hide API key" : "Show API key"}
                    aria-pressed={showKey}
                    className="absolute top-1/2 right-1.5 grid size-7 -translate-y-1/2 place-items-center rounded-lg text-fg-3 hover:text-fg"
                  >
                    {showKey ? <EyeOff size={15} /> : <Eye size={15} />}
                  </button>
                </div>
              )}
            </Field>
          )}

          {method === "paste" && (
            <Field
              label={provider === "gemini" ? "Cookies" : "Refresh-token JSON"}
              error={pasteError ?? undefined}
            >
              {(ids) => (
                <TextArea
                  {...ids}
                  value={paste}
                  onChange={(e) => setPaste(e.target.value)}
                  rows={4}
                  placeholder={
                    provider === "gemini"
                      ? "SAPISID=…; __Secure-1PSID=…; HSID=…"
                      : '{"refresh_token":"1//…","email":"…"}'
                  }
                  className="text-xs num"
                  autoComplete="off"
                  spellCheck={false}
                />
              )}
            </Field>
          )}

          <div className="grid gap-3 sm:grid-cols-2">
            <Field label="Name" error={nameError ?? undefined}>
              {(ids) => (
                <TextInput
                  {...ids}
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  placeholder={provider === "commandcode" ? "cc1" : "acc9"}
                  autoComplete="off"
                />
              )}
            </Field>
            <Field label="Group">
              {(ids) => (
                <TextInput
                  {...ids}
                  value={group}
                  onChange={(e) => setGroup(e.target.value)}
                  placeholder={provider === "commandcode" ? "go" : "pro"}
                  autoComplete="off"
                />
              )}
            </Field>
          </div>

          <div className="flex flex-col gap-3">
            <button
              type="button"
              onClick={() => setShowAdvanced((v) => !v)}
              className="inline-flex w-fit items-center gap-1.5 text-[13px] font-medium text-fg-2 transition-colors hover:text-fg"
            >
              {showAdvanced ? (
                <ChevronDown size={14} className="text-fg-3" />
              ) : (
                <ChevronRight size={14} className="text-fg-3" />
              )}
              Proxy and egress
            </button>
            {showAdvanced && (
              <div className="grid gap-3 rounded-[14px] border border-line-2 bg-panel-2/60 p-3.5 sm:grid-cols-3">
                <Field label="Label">
                  {(ids) => <TextInput {...ids} value={label} onChange={(e) => setLabel(e.target.value)} />}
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
                <Field label="Proxy URL">
                  {(ids) => (
                    <TextInput
                      {...ids}
                      value={proxy}
                      onChange={(e) => setProxy(e.target.value)}
                      placeholder="socks5://127.0.0.1:1080"
                      spellCheck={false}
                    />
                  )}
                </Field>
              </div>
            )}
          </div>

          {(startLogin.isError || createAccount.isError) && (
            <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
              {errorText(startLogin.error ?? createAccount.error)}
            </p>
          )}
        </form>
      )}
    </Dialog>
  );
}

function MethodCard({
  selected,
  onSelect,
  accentBorder,
  accentBg,
  accentIcon,
  accentRadio,
  icon,
  title,
  badge,
  description,
}: {
  selected: boolean;
  onSelect: () => void;
  accentBorder: string;
  accentBg: string;
  accentIcon: string;
  accentRadio: string;
  icon: React.ReactNode;
  title: string;
  badge?: string;
  description: string;
}) {
  return (
    <button
      type="button"
      onClick={onSelect}
      className={`flex w-full items-center gap-3.5 rounded-[16px] border p-3.5 text-left transition-colors ${
        selected ? `${accentBorder} ${accentBg}` : "border-line-2 bg-panel-2 hover:border-line-3"
      }`}
    >
      <span
        className={`grid size-[38px] shrink-0 place-items-center rounded-[11px] ${
          selected ? accentIcon : "bg-line-2 text-fg-2"
        }`}
      >
        {icon}
      </span>
      <span className="min-w-0 flex-1">
        <span className="flex flex-wrap items-center gap-2">
          <span className="text-[14px] font-semibold text-fg">{title}</span>
          {badge && (
            <span className="rounded-full bg-ok/12 px-2 py-0.5 text-[11px] font-semibold text-ok">
              {badge}
            </span>
          )}
        </span>
        <span className="mt-0.5 block text-[13px] text-fg-3">{description}</span>
      </span>
      <span
        aria-hidden
        className={`size-5 shrink-0 rounded-full ${
          selected ? `${accentRadio} bg-panel` : "border-[1.5px] border-ring-off"
        }`}
      />
    </button>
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
