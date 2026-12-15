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
  RefreshCw,
} from "lucide-react";
import { type FormEvent, useEffect, useMemo, useRef, useState } from "react";
import {
  type Account,
  ApiError,
  api,
  type LoginStart,
  type NewAccount,
  type ProviderProfile,
} from "../../lib/api";
import { accountSecondary, accountTitle, kindLabel } from "../../lib/entities";
import { isLoginFlowKind, providerKindFor } from "../../lib/providerHealth";
import { loginPollQuery, peersQuery, providersQuery } from "../../lib/queries";
import { formatCountdown } from "../../lib/useNow";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { Field, TextArea, TextInput } from "../../ui/Fields";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { errorText } from "../../ui/States";
import { useDiscardGuard } from "../../ui/useDiscardGuard";
import { useCopy } from "../shell/clipboard";
import { useShell } from "../shell/ShellContext";
import { antigravityPasteError, commandcodeKeyError, geminiPasteError, normalizeGeminiPaste } from "./paste";

type Method = "browser" | "paste" | "login" | "apikey";

interface LoginNotice {
  state: "failed" | "expired" | "cancelled";
  title: string;
  detail: string;
  openProxy?: boolean;
}

export interface AddedAccountInfo {
  provider: string;
  hostName: string;
  targetPeer: string | null;
  reloginName?: string;
}

interface ProviderChoice {
  id: string;
  kind: string;
  label: string;
  profile?: ProviderProfile | null;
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

// Built-in providers enabled by default on the server (used only while /api/admin/providers loads).
const DEFAULT_ENABLED_BUILTINS = new Set(["gemini", "freepi", "commandcode"]);

/** Antigravity finishes Google sign-in from any browser (the dashboard takes the pasted
 * redirect address); Gemini needs the Chrome window on the OneBridge host. */
function browserLoginFor(kind: string, browserLogin: boolean): boolean {
  return browserLogin || kind === "antigravity";
}

function defaultMethodFor(providerId: string, browserLogin: boolean, commandcodeLogin = false): Method {
  if (providerId === "gemini" || providerId === "antigravity") {
    return browserLoginFor(providerId, browserLogin) ? "browser" : "paste";
  }
  if (providerId === "freepi") {
    return "login";
  }
  if (providerId === "commandcode" && commandcodeLogin) {
    return "login";
  }
  return "apikey";
}

export function AddAccountDialog({
  open,
  initialProvider,
  providerKind,
  reloginAccount = null,
  onClose,
  onAdded,
}: {
  open: boolean;
  initialProvider?: string;
  providerKind?: string;
  reloginAccount?: Account | null;
  onClose: () => void;
  onAdded?: (info: AddedAccountInfo) => void;
}) {
  const qc = useQueryClient();
  const { caps, host } = useShell();
  const commandcodeLoginEnabled = Boolean(caps.login_providers?.includes("commandcode"));
  const isRelogin = reloginAccount !== null;
  const viewingPeer = Boolean(host?.isPeer);
  const providers = useQuery({ ...providersQuery, enabled: open });
  const peers = useQuery({ ...peersQuery, enabled: open && !viewingPeer && !isRelogin });
  const peerList = viewingPeer || isRelogin ? [] : (peers.data ?? []);

  const { builtinChoices, compatChoices } = useMemo(() => {
    const byId = new Map((providers.data ?? []).map((p) => [p.id, p]));
    const builtinIds = new Set(
      (providers.data ?? []).filter((p) => p.kind !== "openai-compat").map((p) => p.id),
    );
    const builtins = BUILTIN_CHOICES.filter((c) =>
      providers.data ? builtinIds.has(c.id) : DEFAULT_ENABLED_BUILTINS.has(c.id),
    ).map((c) => ({ ...c, profile: byId.get(c.id)?.profile ?? null }));
    const compat: ProviderChoice[] = (providers.data ?? [])
      .filter((p) => p.kind === "openai-compat")
      .map((p) => ({
        id: p.id,
        kind: p.kind,
        label: p.display || p.id,
        profile: p.profile ?? null,
        accentBorder: "border-[1.5px] border-lime",
        accentBg: "bg-olive-tint",
        accentIcon: "bg-lime/12 text-lime",
        accentRadio: "border-[6px] border-lime",
      }));
    return {
      builtinChoices: builtins.length > 0 ? builtins : [DEFAULT_CHOICE],
      compatChoices: compat,
    };
  }, [providers.data]);

  const allChoices = useMemo(() => [...builtinChoices, ...compatChoices], [builtinChoices, compatChoices]);

  const resolveKind = (providerId: string): string => {
    if (reloginAccount && providerId === reloginAccount.provider && providerKind !== undefined) {
      return providerKind;
    }
    const fromServer = providerKindFor(providerId, providers.data);
    if (fromServer !== undefined) return fromServer;
    return providerKind ?? providerId;
  };

  const initialId = reloginAccount?.provider || initialProvider || "gemini";
  const [provider, setProvider] = useState(initialId);
  const [method, setMethod] = useState<Method>(() =>
    defaultMethodFor(resolveKind(initialId), caps.browser_login, commandcodeLoginEnabled),
  );
  const [name, setName] = useState(reloginAccount?.name ?? "");
  const [group, setGroup] = useState(reloginAccount?.group ?? "");
  const [label, setLabel] = useState(reloginAccount?.label ?? "");
  const [secret, setSecret] = useState("");
  const [paste, setPaste] = useState("");
  const [proxy, setProxy] = useState("");
  const [priority, setPriority] = useState(0);
  const [targetPeer, setTargetPeer] = useState("");
  const [showKey, setShowKey] = useState(false);
  const [showAdvanced, setShowAdvanced] = useState(false);
  const [touched, setTouched] = useState(false);
  const [keyBlurred, setKeyBlurred] = useState(false);
  const [session, setSession] = useState<LoginStart | null>(null);
  const [loginNotice, setLoginNotice] = useState<LoginNotice | null>(null);
  const dirty =
    name !== (reloginAccount?.name ?? "") ||
    group !== (reloginAccount?.group ?? "") ||
    label !== (reloginAccount?.label ?? "") ||
    secret !== "" ||
    paste !== "" ||
    proxy !== "" ||
    priority !== (reloginAccount?.priority ?? 0) ||
    targetPeer !== "";
  const { guard, dialog } = useDiscardGuard(dirty);

  const prevOpen = useRef(false);
  const keyInputRef = useRef<HTMLInputElement>(null);
  const pasteInputRef = useRef<HTMLTextAreaElement>(null);
  const nameInputRef = useRef<HTMLInputElement>(null);

  const invalidate = () => {
    void qc.invalidateQueries({ queryKey: ["accounts"] });
    void qc.invalidateQueries({ queryKey: ["providers"] });
    void qc.invalidateQueries({ queryKey: ["models"] });
    void qc.invalidateQueries({ queryKey: ["overview"] });
  };

  const localHostName = (viewingPeer ? host?.name : caps.host_name?.trim()) || "this host";
  const localOptionLabel = caps.host_name?.trim() ? `This host (${caps.host_name.trim()})` : "This host";
  const selectedPeer = peerList.find((p) => p.id === targetPeer) ?? null;

  function hostNameFor(peerId: string | null | undefined): string {
    if (!peerId) return localHostName;
    return peerList.find((p) => p.id === peerId)?.name ?? peerId;
  }

  const startLogin = useMutation({
    mutationFn: () =>
      api.loginFlows.start({
        provider,
        target_peer: isRelogin ? undefined : targetPeer || undefined,
        account_id: reloginAccount?.id,
        label: name.trim() || label.trim() || undefined,
        group: group.trim() || undefined,
        proxy_url: proxy.trim() || undefined,
      }),
    onSuccess: (s) => {
      qc.removeQueries({ queryKey: ["login", s.id] });
      setLoginNotice(null);
      setSession(s);
    },
  });
  const launchFlow = useOnce(() => startLogin.mutateAsync());

  const createAccount = useMutation({
    mutationFn: ({ body, peerId }: { body: NewAccount; peerId?: string }) =>
      api.accounts.create(body, peerId),
    onSuccess: (_data, vars) => {
      invalidate();
      onAdded?.({
        provider: vars.body.provider,
        hostName: hostNameFor(vars.peerId),
        targetPeer: vars.peerId ?? null,
        reloginName: reloginAccount ? accountTitle(reloginAccount) : undefined,
      });
      finishAndClose();
    },
  });
  const saveAccount = useOnce((body: NewAccount) =>
    createAccount.mutateAsync({ body, peerId: targetPeer || undefined }),
  );

  function resetForm(target: string, relogin: Account | null = null) {
    const nextId = relogin?.provider || target;
    setProvider(nextId);
    setMethod(defaultMethodFor(resolveKind(nextId), caps.browser_login, commandcodeLoginEnabled));
    setName(relogin?.name ?? "");
    setGroup(relogin?.group ?? "");
    setLabel(relogin?.label ?? "");
    setSecret("");
    setPaste("");
    setProxy("");
    setPriority(relogin?.priority ?? 0);
    setTargetPeer("");
    setShowKey(false);
    setShowAdvanced(false);
    setTouched(false);
    setKeyBlurred(false);
    setSession(null);
    setLoginNotice(null);
    startLogin.reset();
    createAccount.reset();
  }

  // Reset form cleanly only on the closed -> open transition (never mid-session when capabilities refetch).
  // biome-ignore lint/correctness/useExhaustiveDependencies: resetForm only runs on the closed -> open transition
  useEffect(() => {
    const justOpened = open && !prevOpen.current;
    prevOpen.current = open;
    if (!justOpened) return;
    resetForm(
      reloginAccount?.provider || initialProvider || builtinChoices[0]?.id || "gemini",
      reloginAccount,
    );
  }, [open, initialProvider, reloginAccount, builtinChoices, caps.browser_login]);

  // If browser_login flips or providers load and resolve an openai-compat kind, keep method valid without wiping input.
  const selectedKind = resolveKind(provider);
  useEffect(() => {
    if (!open || session) return;
    const isGoogleKind = selectedKind === "gemini" || selectedKind === "antigravity";
    const isFlowKind = selectedKind === "freepi";
    const isCommandCodeLogin = selectedKind === "commandcode" && commandcodeLoginEnabled;
    if (isGoogleKind && method === "browser" && !browserLoginFor(selectedKind, caps.browser_login)) {
      setMethod("paste");
    } else if (isCommandCodeLogin && method !== "login" && method !== "apikey") {
      setMethod("login");
    } else if (!isGoogleKind && !isFlowKind && !isCommandCodeLogin && method !== "apikey") {
      setMethod("apikey");
    }
  }, [caps.browser_login, commandcodeLoginEnabled, method, open, selectedKind, session]);

  function selectProvider(next: string) {
    setProvider(next);
    setMethod(defaultMethodFor(resolveKind(next), caps.browser_login, commandcodeLoginEnabled));
    setTouched(false);
    setKeyBlurred(false);
    setLoginNotice(null);
    startLogin.reset();
    createAccount.reset();
  }

  function selectMethod(next: Method) {
    if (next === "browser" && !browserLoginFor(selectedKind, caps.browser_login)) return;
    setMethod(next);
    setTouched(false);
    setKeyBlurred(false);
    setLoginNotice(null);
    startLogin.reset();
    createAccount.reset();
  }

  function finishAndClose() {
    resetForm(builtinChoices[0]?.id || "gemini");
    onClose();
  }

  function close() {
    if (session) {
      void api.loginFlows.cancel(session.id).catch(() => {});
    }
    finishAndClose();
  }

  function requestClose() {
    guard(close);
  }

  const choice = allChoices.find((c) => c.id === provider) ?? DEFAULT_CHOICE;
  const isGoogle = selectedKind === "gemini" || selectedKind === "antigravity";
  const isFlow = selectedKind === "freepi";
  const isCommandCodeWithLogin = selectedKind === "commandcode" && commandcodeLoginEnabled;
  const isKey = !isGoogle && !isFlow && !isCommandCodeWithLogin;
  const canBrowser = browserLoginFor(selectedKind, caps.browser_login);
  /** No Chrome on this host: Google opens in a new tab here and the address comes back by paste. */
  const remoteGoogle = canBrowser && !caps.browser_login;
  const reloginIsLoginFlow = reloginAccount ? isLoginFlowKind(resolveKind(reloginAccount.provider)) : false;

  const pasteError =
    touched && method === "paste"
      ? selectedKind === "gemini"
        ? geminiPasteError(paste)
        : antigravityPasteError(paste)
      : null;
  const nameError =
    touched && (method === "paste" || method === "apikey") && !name.trim()
      ? "Name the account so you can tell it apart later."
      : null;
  const keyError =
    (touched || keyBlurred) && method === "apikey"
      ? selectedKind === "commandcode"
        ? commandcodeKeyError(secret)
        : !secret.trim()
          ? "Paste the API key."
          : null
      : null;

  function submit(e: FormEvent) {
    e.preventDefault();
    setLoginNotice(null);
    if (method === "browser" || method === "login") {
      if (method === "browser" && !canBrowser) return;
      void launchFlow();
      return;
    }
    setTouched(true);
    if (method === "apikey") {
      const kErr =
        selectedKind === "commandcode"
          ? commandcodeKeyError(secret)
          : !secret.trim()
            ? "Paste the API key."
            : null;
      if (kErr) {
        keyInputRef.current?.focus();
        return;
      }
      const trimmedName = name.trim();
      if (!trimmedName) {
        nameInputRef.current?.focus();
        return;
      }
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
      const err = selectedKind === "gemini" ? geminiPasteError(paste) : antigravityPasteError(paste);
      if (err) {
        pasteInputRef.current?.focus();
        return;
      }
      const trimmedName = name.trim();
      if (!trimmedName) {
        nameInputRef.current?.focus();
        return;
      }
      void saveAccount({
        provider,
        name: trimmedName,
        label: label.trim() || undefined,
        group: group.trim() || undefined,
        secret: selectedKind === "gemini" ? normalizeGeminiPaste(paste) : paste.trim(),
        priority,
        proxy_url: proxy.trim() || undefined,
      });
    }
  }

  const busy = startLogin.isPending || createAccount.isPending;
  const gridCols = builtinChoices.length >= 5 ? "grid-cols-3 sm:grid-cols-5" : "grid-cols-2 sm:grid-cols-4";
  const activeTargetHostName = hostNameFor(session?.target_peer ?? (targetPeer || null));

  const headerHostPill = isRelogin ? undefined : peerList.length > 0 && !session ? (
    <div className="inline-flex items-center gap-1.5 rounded-lg border border-line-2 bg-panel-2 py-1 pr-1.5 pl-2.5 text-xs">
      <span className="text-fg-3">Add to:</span>
      <span
        aria-hidden
        className={`size-1.5 shrink-0 rounded-full ${selectedPeer?.status === "down" ? "bg-bad" : "bg-ok"}`}
      />
      <select
        aria-label="Add to"
        value={targetPeer}
        onChange={(e) => setTargetPeer(e.target.value)}
        className="h-6 border-0 bg-transparent py-0 pr-6 pl-0 text-xs font-semibold text-fg focus:outline-none"
      >
        <option value="" className="bg-panel text-fg">
          {localOptionLabel}
        </option>
        {peerList.map((peer) => (
          <option key={peer.id} value={peer.id} className="bg-panel text-fg">
            {peer.status === "down" ? `${peer.name} (offline)` : peer.name}
          </option>
        ))}
      </select>
    </div>
  ) : (
    <span className="inline-flex items-center gap-1.5 rounded-lg border border-line-2 bg-panel-2 px-2.5 py-1 text-xs">
      <span className="text-fg-3">Add to:</span>
      <span aria-hidden className="size-1.5 shrink-0 rounded-full bg-ok" />
      <span className="font-semibold text-fg">{activeTargetHostName}</span>
    </span>
  );

  const formFooter = session ? undefined : (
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
        form="add-account-form"
        disabled={busy || (method === "browser" && !canBrowser)}
        busy={busy}
        className="h-10 rounded-[12px] px-4 text-sm"
      >
        {method === "browser" ? (
          <>
            <ExternalLink size={15} />
            {startLogin.isPending ? "Opening…" : remoteGoogle ? "Continue with Google" : "Launch browser"}
          </>
        ) : method === "login" ? (
          <>
            <ExternalLink size={15} />
            {startLogin.isPending
              ? "Starting…"
              : selectedKind === "commandcode"
                ? "Login with Command Code"
                : `Sign in to ${kindLabel(provider)}`}
          </>
        ) : createAccount.isPending ? (
          "Checking…"
        ) : isRelogin && method === "apikey" ? (
          "Update key"
        ) : (
          "Add account"
        )}
      </Button>
    </>
  );

  return (
    <>
      <Dialog
        open={open}
        onClose={requestClose}
        title={reloginAccount ? (reloginIsLoginFlow ? "Log in again" : "Update API key") : "Add account"}
        headerExtra={headerHostPill}
        subtitle={
          reloginAccount
            ? reloginIsLoginFlow
              ? `Replace the credentials for ${accountTitle(reloginAccount)} (${accountSecondary(reloginAccount)}).`
              : `Replace the API key for ${accountTitle(reloginAccount)}.`
            : undefined
        }
        width={620}
        footer={formFooter}
      >
        {session ? (
          <div className="flex flex-col gap-4">
            {!reloginAccount && (
              <div className={`grid gap-2 ${gridCols}`} aria-hidden>
                {builtinChoices.map((item) => {
                  const active = item.id === session.provider;
                  return (
                    <div
                      key={item.id}
                      className={`flex h-[68px] flex-col items-center justify-center gap-1.5 rounded-[14px] border px-1.5 text-center ${
                        active
                          ? `${item.accentBorder} ${item.accentBg}`
                          : "border-line bg-panel-2/60 opacity-50"
                      }`}
                    >
                      <ProviderLogo kind={item.kind} name={item.label} profile={item.profile} size={28} />
                      <span
                        className={`max-w-full truncate text-[11px] ${active ? "font-semibold text-fg" : "text-fg-3"}`}
                      >
                        {item.label}
                      </span>
                    </div>
                  );
                })}
              </div>
            )}
            <SessionStep
              start={session}
              targetHostName={hostNameFor(session.target_peer ?? (targetPeer || null))}
              isPeerTarget={Boolean(session.target_peer ?? targetPeer)}
              reloginLabel={reloginAccount ? accountTitle(reloginAccount) : null}
              onEnd={(notice) => {
                setSession(null);
                setLoginNotice(notice);
                if (notice.openProxy) setShowAdvanced(true);
                startLogin.reset();
              }}
              onDone={(resolvedPeer) => {
                const peerId = resolvedPeer ?? session.target_peer ?? (targetPeer || null);
                invalidate();
                onAdded?.({
                  provider: session.provider,
                  hostName: hostNameFor(peerId),
                  targetPeer: peerId,
                  reloginName: reloginAccount ? accountTitle(reloginAccount) : undefined,
                });
                finishAndClose();
              }}
              onInvalidate={invalidate}
            />
          </div>
        ) : (
          <form id="add-account-form" onSubmit={submit} noValidate className="flex flex-col gap-4">
            {reloginAccount ? (
              <div className="flex items-center gap-3 rounded-[16px] border border-line-2 bg-panel-2 px-3.5 py-3">
                <ProviderLogo
                  kind={reloginAccount.provider}
                  name={accountTitle(reloginAccount)}
                  profile={providers.data?.find((p) => p.id === reloginAccount.provider)?.profile}
                  size={32}
                />
                <div className="min-w-0 flex-1">
                  <p className="truncate text-[14px] font-semibold text-fg">{accountTitle(reloginAccount)}</p>
                  <p className="truncate text-xs text-fg-3">
                    {kindLabel(reloginAccount.provider)} · {accountSecondary(reloginAccount)}
                  </p>
                </div>
              </div>
            ) : (
              <fieldset className={`m-0 grid border-0 p-0 gap-2 ${gridCols}`} aria-label="Provider">
                {builtinChoices.map((item) => {
                  const active = item.id === provider;
                  return (
                    <button
                      key={item.id}
                      type="button"
                      aria-pressed={active}
                      onClick={() => selectProvider(item.id)}
                      className={`flex h-[74px] flex-col items-center justify-center gap-1.5 rounded-[16px] border px-1.5 text-center transition-colors ${
                        active
                          ? `${item.accentBorder} ${item.accentBg}`
                          : "border-line-2 bg-panel-2 hover:border-line-3"
                      }`}
                    >
                      <ProviderLogo kind={item.kind} name={item.label} profile={item.profile} size={30} />
                      <span
                        className={`max-w-full truncate text-[11.5px] tracking-[-0.01em] ${
                          active ? "font-semibold text-fg" : "font-medium text-fg-2"
                        }`}
                      >
                        {item.label}
                      </span>
                    </button>
                  );
                })}
              </fieldset>
            )}

            {!isRelogin && compatChoices.length > 0 && (
              <fieldset
                className="m-0 flex flex-wrap items-center gap-2 border-0 p-0"
                aria-label="Custom providers"
              >
                <span className="text-xs font-medium text-fg-3">Custom:</span>
                {compatChoices.map((item) => {
                  const active = item.id === provider;
                  return (
                    <button
                      key={item.id}
                      type="button"
                      aria-pressed={active}
                      onClick={() => selectProvider(item.id)}
                      className={`inline-flex items-center gap-1.5 rounded-[10px] border px-2.5 py-1 text-xs font-medium transition-colors ${
                        active
                          ? "border-lime bg-olive-tint text-fg"
                          : "border-line-2 bg-panel-2 text-fg-2 hover:border-line-3"
                      }`}
                    >
                      <ProviderLogo kind={item.kind} name={item.label} profile={item.profile} size={18} />
                      {item.label}
                    </button>
                  );
                })}
              </fieldset>
            )}

            {selectedPeer && (
              <p className="rounded-xl border border-line-2 bg-panel-2/70 px-3.5 py-2 text-xs text-fg-2">
                {selectedPeer.status === "down"
                  ? `${selectedPeer.name} was unreachable on the last check. Sign-in still runs here and forwards credentials to ${selectedPeer.name}.`
                  : `Sign-in runs on ${localHostName} and forwards sealed credentials straight to ${selectedPeer.name} without saving them locally.`}
              </p>
            )}

            {isGoogle && (
              <fieldset className="m-0 flex flex-col gap-2.5 border-0 p-0" aria-label="Sign-in method">
                <MethodCard
                  selected={method === "browser"}
                  disabled={!canBrowser}
                  onSelect={() => selectMethod("browser")}
                  accentBorder={choice.accentBorder}
                  accentBg={choice.accentBg}
                  accentIcon={choice.accentIcon}
                  accentRadio={choice.accentRadio}
                  icon={<AppWindow size={18} />}
                  title={remoteGoogle ? "Login with Google" : "Login with Google (Isolated Chrome)"}
                  badge={canBrowser ? "Recommended" : "Host only"}
                  badgeTone={canBrowser ? "ok" : "muted"}
                  description={
                    remoteGoogle
                      ? "Sign in on Google's page in a new tab, then paste the address it ends on. Works from any browser."
                      : caps.browser_login
                        ? selectedPeer
                          ? `Opens clean Chrome on ${localHostName}, captures credentials, forwards sealed to ${selectedPeer.name}.`
                          : "Opens a clean browser window and saves the session once you sign in."
                        : `Available locally on a host with browser login, or run "onebridge login ${provider} --peer ${caps.host_name || "host"}" from your Mac.`
                  }
                />
                <MethodCard
                  selected={method === "paste"}
                  onSelect={() => selectMethod("paste")}
                  accentBorder={choice.accentBorder}
                  accentBg={choice.accentBg}
                  accentIcon={choice.accentIcon}
                  accentRadio={choice.accentRadio}
                  icon={<Cookie size={18} />}
                  title={provider === "gemini" ? "Paste cookies manually" : "Paste refresh-token JSON"}
                  badge={!canBrowser ? "Recommended" : undefined}
                  description={
                    provider === "gemini"
                      ? "Fallback from an Incognito window. Close the tab without signing out."
                      : "JSON containing refresh_token from Antigravity login."
                  }
                />
              </fieldset>
            )}

            {isFlow && (
              <fieldset className="m-0 flex flex-col gap-2 border-0 p-0" aria-label="Sign-in method">
                <MethodCard
                  selected
                  onSelect={() => selectMethod("login")}
                  accentBorder={choice.accentBorder}
                  accentBg={choice.accentBg}
                  accentIcon={choice.accentIcon}
                  accentRadio={choice.accentRadio}
                  icon={provider === "freepi" ? <ExternalLink size={18} /> : <FileCode2 size={18} />}
                  title={provider === "freepi" ? "Sign in with GitHub" : "Device code sign-in"}
                  badge="Recommended"
                  description={
                    provider === "freepi"
                      ? "OneBridge gives you a sign-in link and confirmation code, then waits for completion."
                      : "Open the verification link and approve the short code in your browser."
                  }
                />
                {provider === "freepi" && (
                  <p className="px-1 text-xs text-fg-3">
                    FreePi&apos;s Terms apply to each connected account; multi-account use can trigger
                    upstream review.
                  </p>
                )}
              </fieldset>
            )}

            {isCommandCodeWithLogin && (
              <fieldset className="m-0 flex flex-col gap-2.5 border-0 p-0" aria-label="Sign-in method">
                <MethodCard
                  selected={method === "login"}
                  onSelect={() => selectMethod("login")}
                  accentBorder={choice.accentBorder}
                  accentBg={choice.accentBg}
                  accentIcon={choice.accentIcon}
                  accentRadio={choice.accentRadio}
                  icon={<ExternalLink size={18} />}
                  title="Login with Command Code"
                  badge="Recommended"
                  description="Sign in on commandcode.ai in your browser. If an account for the same user already exists, its key is replaced."
                />
                <MethodCard
                  selected={method === "apikey"}
                  onSelect={() => selectMethod("apikey")}
                  accentBorder={choice.accentBorder}
                  accentBg={choice.accentBg}
                  accentIcon={choice.accentIcon}
                  accentRadio={choice.accentRadio}
                  icon={<KeyRound size={18} />}
                  title="API key"
                  description="Keys start with user_. Paste one from commandcode.ai."
                />
              </fieldset>
            )}

            {isKey && (
              <fieldset className="m-0 flex flex-col gap-2 border-0 p-0" aria-label="Sign-in method">
                <MethodCard
                  selected
                  onSelect={() => selectMethod("apikey")}
                  accentBorder={choice.accentBorder}
                  accentBg={choice.accentBg}
                  accentIcon={choice.accentIcon}
                  accentRadio={choice.accentRadio}
                  icon={<KeyRound size={18} />}
                  title="API key"
                  badge="Recommended"
                  description={
                    selectedKind === "commandcode"
                      ? "Keys start with user_. Paste one from commandcode.ai."
                      : `Paste an API key for ${choice.label}. Checked once before saving.`
                  }
                />
              </fieldset>
            )}

            {method === "apikey" && (
              <Field label="API key" error={keyError ?? undefined}>
                {(ids) => (
                  <div className="relative">
                    <TextInput
                      ref={keyInputRef}
                      {...ids}
                      type={showKey ? "text" : "password"}
                      value={secret}
                      onChange={(e) => setSecret(e.target.value)}
                      onBlur={() => {
                        if (secret.trim()) setKeyBlurred(true);
                      }}
                      className="pr-11 num"
                      autoComplete="off"
                      spellCheck={false}
                      placeholder={selectedKind === "commandcode" ? "user_…" : "sk-…"}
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

            {method === "apikey" && selectedKind === "commandcode" && (
              <p className="px-1 text-xs leading-relaxed text-fg-3">
                The Go plan works only inside Command Code. Use a key from GOAT or above.{" "}
                <a
                  href="https://commandcode.ai/settings/keys"
                  target="_blank"
                  rel="noopener noreferrer"
                  className="inline-flex items-center gap-1 font-medium text-lime hover:underline"
                >
                  Create an API key
                  <ExternalLink size={12} />
                </a>
              </p>
            )}

            {method === "paste" && (
              <Field
                label={provider === "gemini" ? "Cookies" : "Refresh-token JSON"}
                error={pasteError ?? undefined}
              >
                {(ids) => (
                  <TextArea
                    ref={pasteInputRef}
                    {...ids}
                    value={paste}
                    onChange={(e) => setPaste(e.target.value)}
                    rows={4}
                    placeholder={
                      provider === "gemini"
                        ? "SID=…; SAPISID=…; __Secure-1PSID=…; OSID=…"
                        : '{"refresh_token":"1//…","email":"…"}'
                    }
                    className="text-xs num"
                    autoComplete="off"
                    spellCheck={false}
                  />
                )}
              </Field>
            )}

            <div className="grid grid-cols-1 gap-3.5 sm:grid-cols-2">
              <Field
                label={
                  method === "browser" || method === "login" ? "Account name (optional)" : "Account name"
                }
                error={nameError ?? undefined}
              >
                {(ids) => (
                  <TextInput
                    ref={nameInputRef}
                    {...ids}
                    value={name}
                    onChange={(e) => setName(e.target.value)}
                    placeholder={provider === "commandcode" ? "cc1" : "acc10"}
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
                aria-expanded={showAdvanced}
                onClick={() => setShowAdvanced((v) => !v)}
                className="inline-flex w-fit items-center gap-1.5 text-[12.5px] font-medium text-fg-3 transition-colors hover:text-fg"
              >
                {showAdvanced ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
                Proxy and per-account egress (optional)
              </button>
              {showAdvanced && (
                <div
                  className={`grid gap-3 rounded-[14px] border border-line-2 bg-panel-2/60 p-3.5 ${
                    method === "paste" || method === "apikey" ? "sm:grid-cols-3" : ""
                  }`}
                >
                  {(method === "paste" || method === "apikey") && (
                    <>
                      <Field label="Label">
                        {(ids) => (
                          <TextInput {...ids} value={label} onChange={(e) => setLabel(e.target.value)} />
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
                    </>
                  )}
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

            {loginNotice && (
              <div
                role={loginNotice.state === "cancelled" ? "status" : "alert"}
                className={`rounded-xl px-3.5 py-2.5 text-[13px] ${
                  loginNotice.state === "cancelled"
                    ? "border border-line-2 bg-panel-2 text-fg-2"
                    : "bg-bad/10 text-bad"
                }`}
              >
                <p className="font-semibold">{loginNotice.title}</p>
                <p className="mt-0.5 text-xs opacity-90">{loginNotice.detail}</p>
                {isCommandCodeWithLogin && loginNotice.state !== "cancelled" && (
                  <div className="mt-2.5 flex flex-wrap items-center gap-2">
                    <Button
                      size="sm"
                      variant="secondary"
                      onClick={() => {
                        setLoginNotice(null);
                        setMethod("login");
                        void launchFlow();
                      }}
                      disabled={busy}
                    >
                      Try again
                    </Button>
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() => {
                        setLoginNotice(null);
                        setMethod("apikey");
                        requestAnimationFrame(() => keyInputRef.current?.focus());
                      }}
                    >
                      Paste API key instead
                    </Button>
                  </div>
                )}
              </div>
            )}

            {(startLogin.isError || createAccount.isError) && (
              <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
                {errorText(startLogin.error ?? createAccount.error)}
              </p>
            )}
          </form>
        )}
      </Dialog>
      {dialog}
    </>
  );
}

function CopyButton({
  text,
  label,
  buttonText = "Copy",
  className = "",
}: {
  text: string;
  label: string;
  buttonText?: string;
  className?: string;
}) {
  const { state, copy } = useCopy();
  return (
    <Button size="sm" onClick={() => void copy(text)} aria-label={label} className={className}>
      {state === "copied" ? <Check size={14} className="text-ok" /> : <Copy size={14} />}
      <span aria-live="polite">
        {state === "copied" ? "Copied" : state === "failed" ? "Failed" : buttonText}
      </span>
    </Button>
  );
}

function formatRemainingClock(targetMs: number, now: number): string {
  const sec = Math.max(0, Math.floor((targetMs - now) / 1000));
  if (sec >= 3600) return `${formatCountdown(targetMs, now)} remaining`;
  const m = Math.floor(sec / 60);
  const s = sec % 60;
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")} remaining`;
}

function MethodCard({
  selected,
  disabled = false,
  onSelect,
  accentBorder,
  accentBg,
  accentIcon,
  accentRadio,
  icon,
  title,
  badge,
  badgeTone = "ok",
  description,
}: {
  selected: boolean;
  disabled?: boolean;
  onSelect: () => void;
  accentBorder: string;
  accentBg: string;
  accentIcon: string;
  accentRadio: string;
  icon: React.ReactNode;
  title: string;
  badge?: string;
  badgeTone?: "ok" | "muted";
  description: string;
}) {
  return (
    <button
      type="button"
      aria-pressed={selected}
      disabled={disabled}
      onClick={onSelect}
      className={`flex w-full items-center gap-3.5 rounded-[16px] border p-3.5 text-left transition-colors ${
        disabled
          ? "cursor-not-allowed border-line bg-panel-2/50 opacity-55"
          : selected
            ? `${accentBorder} ${accentBg}`
            : "border-line-2 bg-panel-2 hover:border-line-3"
      }`}
    >
      <span
        className={`grid size-[38px] shrink-0 place-items-center rounded-[11px] ${
          selected && !disabled ? accentIcon : "bg-line-2 text-fg-2"
        }`}
      >
        {icon}
      </span>
      <span className="min-w-0 flex-1">
        <span className="flex flex-wrap items-center gap-2">
          <span className="text-[14px] font-semibold text-fg">{title}</span>
          {badge && (
            <span
              className={`rounded-full px-2 py-0.5 text-[11px] font-semibold ${
                badgeTone === "ok" ? "bg-ok/12 text-ok" : "bg-raise text-fg-3"
              }`}
            >
              {badge}
            </span>
          )}
        </span>
        <span className="mt-0.5 block text-[13px] text-fg-3">{description}</span>
      </span>
      <span
        aria-hidden
        className={`size-5 shrink-0 rounded-full ${
          selected && !disabled ? `${accentRadio} bg-panel` : "border-[1.5px] border-ring-off"
        }`}
      />
    </button>
  );
}

function formatRedirectError(err: unknown): string {
  if (err instanceof ApiError) {
    const code = err.code.toLowerCase();
    if (code === "login_finished") {
      return "This sign-in was already completed. Close this dialog or start a new sign-in.";
    }
    if (code === "login_expired" || code === "expired" || /expired/i.test(err.message)) {
      return "This sign-in attempt expired. Start again to get a fresh link.";
    }
    if (
      code === "login_denied" ||
      code === "denied" ||
      code === "access_denied" ||
      /denied/i.test(err.message)
    ) {
      return "Sign-in was denied. Start again if you want to try once more.";
    }
    if (code === "plan_not_supported") {
      return "This Command Code plan works only inside Command Code. OneBridge needs the GOAT plan or above.";
    }
    if (code === "credential_rejected") {
      return "Command Code rejected that API key. Try signing in again or paste an API key instead.";
    }
    if (code === "account_name_taken") {
      return "An account with this name already exists. Use Log in again from that account's menu instead.";
    }
    if (code === "identity_mismatch") {
      return "This account belongs to another Command Code user. Sign in with the same user and try again.";
    }
    if (code === "identity_in_use") {
      return "Another account already holds this Command Code user.";
    }
    if (code.includes("state") || /state/i.test(err.message)) {
      return "That address is from an older sign-in attempt. Open the current sign-in link and paste the new address.";
    }
  }
  return errorText(err);
}

function SessionStep({
  start,
  targetHostName,
  isPeerTarget,
  reloginLabel,
  onEnd,
  onDone,
  onInvalidate,
}: {
  start: LoginStart;
  targetHostName: string;
  isPeerTarget: boolean;
  reloginLabel: string | null;
  onEnd: (notice: LoginNotice) => void;
  onDone: (targetPeer: string | null) => void;
  onInvalidate: () => void;
}) {
  const [now, setNow] = useState(() => Date.now());
  const [cancelling, setCancelling] = useState(false);
  const [doneInfo, setDoneInfo] = useState<{
    peer: string | null;
    identity: string | null;
    identityBound: boolean;
  } | null>(null);
  const finished = useRef(false);
  const isCommandCode = start.provider === "commandcode";
  const poll = useQuery({
    ...loginPollQuery(start.id, start.interval_ms),
    enabled: !cancelling && doneInfo === null,
  });
  const state = poll.data?.state ?? "pending";

  useEffect(() => {
    if (state !== "pending") return;
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, [state]);

  useEffect(() => {
    if (finished.current) return;
    if (state === "done") {
      finished.current = true;
      const peer = poll.data?.target_peer ?? start.target_peer ?? null;
      if (isCommandCode) {
        onInvalidate();
        setDoneInfo({
          peer,
          identity: poll.data?.identity ?? null,
          identityBound: Boolean(poll.data?.identity_bound),
        });
      } else {
        onDone(peer);
      }
      return;
    }
    if (state === "failed" || state === "expired" || state === "cancelled") {
      finished.current = true;
      const errCode = poll.data?.error?.code;
      const errMessage = poll.data?.error?.message;
      const title =
        state === "expired"
          ? "This attempt expired"
          : state === "cancelled"
            ? "Sign-in was cancelled"
            : errCode === "identity_mismatch"
              ? "Different account signed in"
              : errCode === "state_mismatch"
                ? "Sign-in link is from an older attempt"
                : errCode === "plan_not_supported"
                  ? "Plan not supported"
                  : errCode === "login_denied" || errCode === "denied" || errCode === "access_denied"
                    ? "Sign-in was denied"
                    : errCode === "login_expired"
                      ? "This attempt expired"
                      : errCode === "login_finished"
                        ? "Sign-in already completed"
                        : errCode === "credential_rejected"
                          ? "API key rejected"
                          : errCode === "account_name_taken"
                            ? "Account name already taken"
                            : errCode === "identity_in_use"
                              ? "User already connected"
                              : errCode === "peer_unreachable"
                                ? `Could not reach ${targetHostName}`
                                : errCode === "peer_rejected"
                                  ? `${targetHostName} rejected the credentials`
                                  : "Sign-in failed";
      const mismatchSuffix = "Nothing was changed — sign in with the same account and try again.";
      const detail =
        errCode === "identity_mismatch"
          ? errMessage
            ? /nothing was changed/i.test(errMessage)
              ? errMessage
              : `${errMessage} ${mismatchSuffix}`
            : `The account you signed in with does not match ${reloginLabel ?? "this account"}. ${mismatchSuffix}`
          : (errMessage ??
            (state === "expired" || errCode === "login_expired"
              ? "The code or link timed out. Your details were kept — start again to get a fresh one."
              : state === "cancelled"
                ? "Your details were kept. Start again whenever you're ready."
                : errCode === "state_mismatch"
                  ? "Open the latest sign-in link instead of an older tab."
                  : errCode === "plan_not_supported"
                    ? "This Command Code plan works only inside Command Code. OneBridge needs the GOAT plan or above."
                    : errCode === "login_denied" || errCode === "denied" || errCode === "access_denied"
                      ? "Access was denied on the sign-in page. Try again or paste an API key instead."
                      : errCode === "login_finished"
                        ? "This sign-in was already completed. Start again if you need a new attempt."
                        : errCode === "credential_rejected"
                          ? "Command Code rejected the key. Try again or paste an API key instead."
                          : errCode === "account_name_taken"
                            ? "A pasted-key account already has this name. Use Update key on that account's card instead."
                            : errCode === "identity_in_use"
                              ? "Another account on OneBridge already holds this Command Code user."
                              : errCode === "peer_unreachable"
                                ? `Check that ${targetHostName} is online in Settings → Peers and try again.`
                                : errCode === "peer_rejected"
                                  ? "Try setting a Proxy URL under Proxy and egress, then start again."
                                  : "Start again to get a new code or link."));
      onEnd({ state, title, detail, openProxy: errCode === "peer_rejected" });
    }
  }, [
    state,
    isCommandCode,
    poll.data?.error?.code,
    poll.data?.error?.message,
    poll.data?.target_peer,
    poll.data?.identity,
    poll.data?.identity_bound,
    start.target_peer,
    targetHostName,
    reloginLabel,
    onDone,
    onEnd,
    onInvalidate,
  ]);

  const cancelAttempt = useOnce(async () => {
    if (finished.current) return;
    setCancelling(true);
    try {
      await api.loginFlows.cancel(start.id);
    } catch {
      // Session may already be expired or gone on the server; still return cleanly.
    }
    if (!finished.current) {
      finished.current = true;
      onEnd({
        state: "cancelled",
        title: "Sign-in was cancelled",
        detail: "Your details were kept so you can edit them or try again.",
      });
    }
  });

  if (doneInfo !== null) {
    return (
      <div className="flex flex-col gap-4">
        <div
          role="status"
          className="flex flex-col gap-2 rounded-2xl border border-ok/30 bg-ok/10 p-4 text-fg"
        >
          <div className="flex items-center gap-2 text-ok">
            <Check size={16} />
            <h3 className="text-[15px] font-semibold">Account added</h3>
          </div>
          {reloginLabel && doneInfo.identityBound && doneInfo.identity && (
            <p className="text-[13px] font-medium text-fg">
              Now signed in as <span className="font-semibold">{doneInfo.identity}</span>.
            </p>
          )}
          <p className="text-[13px] leading-relaxed text-fg-2">
            Command Code is ready on <span className="font-semibold text-fg">{targetHostName}</span>. If this
            user already had an account on OneBridge, its existing API key was replaced.
          </p>
        </div>
        <div className="flex justify-end">
          <Button
            variant="primary"
            onClick={() => onDone(doneInfo.peer)}
            className="h-10 rounded-[12px] px-4 text-sm"
          >
            Done
          </Button>
        </div>
      </div>
    );
  }

  const pollGone = poll.error instanceof ApiError && poll.error.status === 404;
  const pollSec = Math.max(1, Math.round((start.interval_ms || 2000) / 1000));
  const waitingHeading =
    start.provider === "freepi"
      ? "Sign in with GitHub · Waiting"
      : start.provider === "commandcode"
        ? "Login with Command Code · Waiting"
        : start.flow === "popup"
          ? "Isolated browser · Waiting"
          : start.flow === "redirect"
            ? "Login with Google · Waiting"
            : "Device code sign-in · Waiting";
  const primaryCode = start.flow === "device_code" ? start.user_code : start.confirm_code;
  const primaryUrl = start.flow === "device_code" ? start.verification_url : start.connect_url;

  return (
    <div className="flex flex-col gap-4">
      {isPeerTarget && (
        <p className="rounded-xl border border-line-2 bg-panel-2 px-3.5 py-2 text-xs text-fg-2">
          Target host: <span className="font-semibold text-fg">{targetHostName}</span>. Credentials will be
          forwarded straight to {targetHostName} once sign-in finishes.
        </p>
      )}

      <div className="flex flex-col gap-3.5 rounded-2xl border border-[#1E544C] bg-[#101618] p-4">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2.5">
            <span className="size-2 shrink-0 animate-pulse rounded-full bg-[#2DD4BF]" aria-hidden />
            <span className="text-[14px] font-semibold text-fg">{waitingHeading}</span>
          </div>
          <span className="font-mono text-xs text-[#2DD4BF] num">
            {start.expires_at_ms > now ? formatRemainingClock(start.expires_at_ms, now) : "expiring…"}
          </span>
        </div>

        {start.flow === "redirect" ? (
          <RedirectStep loginId={start.id} authUrl={start.auth_url ?? ""} />
        ) : start.flow === "popup" ? (
          <div className="flex flex-col gap-1.5 rounded-xl border border-line-2 bg-well px-4 py-3">
            <p className="text-[13px] leading-relaxed text-fg-2">
              {start.message ??
                "A Chrome window opened on the machine running OneBridge; finish signing in there."}
            </p>
            <p className="text-xs text-fg-3">
              The window closes by itself once OneBridge captures the session.
            </p>
          </div>
        ) : (
          <>
            {primaryCode && (
              <div className="flex items-center justify-between gap-3 rounded-xl border border-line-2 bg-well px-4 py-3.5">
                <div className="min-w-0">
                  <p className="text-[10.5px] font-semibold tracking-[0.08em] text-fg-3 uppercase">
                    {start.flow === "device_code" ? "Device code" : "Confirmation code"}
                  </p>
                  <code className="mt-0.5 block font-mono text-2xl font-bold tracking-[0.18em] text-lime num">
                    {primaryCode}
                  </code>
                </div>
                <CopyButton
                  text={primaryCode}
                  label={start.flow === "device_code" ? "Copy code" : "Copy confirmation code"}
                  buttonText="Copy code"
                  className="h-9 bg-panel-2"
                />
              </div>
            )}

            {start.flow === "device_code" && start.confirm_code && (
              <div className="flex items-center gap-2 rounded-xl border border-line-2 bg-well p-2 pl-4">
                <span className="text-xs text-fg-3">Confirm code</span>
                <code className="flex-1 font-mono text-base font-semibold tracking-[0.14em] num">
                  {start.confirm_code}
                </code>
                <CopyButton text={start.confirm_code} label="Copy confirmation code" />
              </div>
            )}

            {primaryUrl && (
              <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                <a
                  href={primaryUrl}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="inline-flex h-10 items-center justify-center gap-1.5 rounded-xl bg-lime px-4 text-[13px] font-semibold text-ink transition-colors hover:bg-lime-hover"
                >
                  <ExternalLink size={14} />
                  {start.flow === "device_code" ? "Open verification page" : "Open sign-in link"}
                </a>
                <CopyButton
                  text={primaryUrl}
                  label={start.flow === "device_code" ? "Copy verification link" : "Copy sign-in link"}
                  buttonText="Copy link for Incognito"
                  className="h-10 w-full justify-center rounded-xl bg-panel-2 text-[13px]"
                />
              </div>
            )}

            <p className="text-[11.5px] leading-relaxed text-fg-3">
              {start.provider === "freepi"
                ? "Use Incognito when signing into a second GitHub account. Auto-ad impression reporting defaults to On and can be toggled per account."
                : "Open the verification link in your browser, approve the code, and this dialog closes automatically once complete."}
            </p>
          </>
        )}
      </div>

      {poll.isError && (
        <div
          role="alert"
          className="flex items-center justify-between gap-3 rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad"
        >
          <span>
            {pollGone
              ? "This sign-in session is no longer active on OneBridge. Cancel and start a new one."
              : errorText(poll.error)}
          </span>
          {!pollGone && (
            <Button size="sm" variant="ghost" onClick={() => void poll.refetch()} disabled={poll.isFetching}>
              <RefreshCw size={13} className={poll.isFetching ? "animate-spin" : ""} />
              Retry
            </Button>
          )}
        </div>
      )}

      <div className="flex flex-wrap items-center justify-between gap-3 border-t border-line pt-4">
        <div className="flex items-center gap-2 text-xs text-fg-3" role="status">
          <Loader2 size={14} className="animate-spin text-lime" />
          <span>
            {cancelling
              ? "Cancelling…"
              : start.flow === "popup"
                ? "Waiting for the Chrome window…"
                : `Polling ${kindLabel(start.provider)} every ${pollSec}s · closes automatically on success`}
          </span>
        </div>
        <Button
          variant="danger"
          disabled={cancelling}
          busy={cancelling}
          onClick={() => void cancelAttempt()}
          className="h-10 rounded-[12px] px-4 text-[13px]"
        >
          {cancelling ? "Cancelling…" : "Cancel sign-in"}
        </Button>
      </div>
    </div>
  );
}

/** Redirect sign-in (Antigravity Google): open the sign-in link, and on a headless host paste
 * back the loopback callback address so OneBridge can finish the exchange. */
function RedirectStep({ loginId, authUrl }: { loginId: string; authUrl: string }) {
  const [pasted, setPasted] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [sent, setSent] = useState(false);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const complete = useMutation({
    mutationFn: (address: string) => api.loginFlows.complete(loginId, address),
    onSuccess: () => {
      setError(null);
      setSent(true);
    },
    onError: (err) => setError(formatRedirectError(err)),
  });
  const send = useOnce(async () => {
    const address = pasted.trim();
    const hasCallbackParam = /[?&](code|error)=/.test(address);
    if (!/^https?:\/\/(127\.0\.0\.1|localhost)[:/]/i.test(address) || !hasCallbackParam) {
      setError(
        "Paste the whole address from the browser bar. It starts with http://127.0.0.1 and contains code=.",
      );
      inputRef.current?.focus();
      return;
    }
    setError(null);
    await complete.mutateAsync(address).catch(() => {});
  });

  return (
    <div className="flex flex-col gap-3">
      <ol className="flex flex-col gap-1.5 pl-5 text-[13px] leading-relaxed text-fg-2 list-decimal">
        <li>Open Google sign-in and choose the account. Use a private window for a second account.</li>
        <li>
          After you allow access, the tab shows a page that cannot be reached. That is expected: copy the
          whole address from its address bar.
        </li>
        <li>Paste it below and finish.</li>
      </ol>
      <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
        <a
          href={authUrl}
          target="_blank"
          rel="noopener noreferrer"
          className="inline-flex h-10 items-center justify-center gap-1.5 rounded-xl bg-lime px-4 text-[13px] font-semibold text-ink transition-colors hover:bg-lime-hover"
        >
          <ExternalLink size={14} />
          Open Google sign-in
        </a>
        <CopyButton
          text={authUrl}
          label="Copy sign-in link"
          buttonText="Copy link for a private window"
          className="h-10 w-full justify-center rounded-xl bg-panel-2 text-[13px]"
        />
      </div>
      <Field label="Address after sign-in" error={error ?? undefined}>
        {(ids) => (
          <TextArea
            ref={inputRef}
            {...ids}
            value={pasted}
            onChange={(e) => {
              setPasted(e.target.value);
              if (error) setError(null);
            }}
            rows={3}
            spellCheck={false}
            autoComplete="off"
            className="font-mono text-xs"
            placeholder="http://127.0.0.1:…/callback?state=…&code=…"
            disabled={sent}
          />
        )}
      </Field>
      <Button
        variant="primary"
        onClick={() => void send()}
        disabled={complete.isPending || sent || !pasted.trim()}
        busy={complete.isPending}
        className="h-10 rounded-[12px] px-4 text-sm"
      >
        {sent ? "Checking the account…" : complete.isPending ? "Finishing…" : "Finish sign-in"}
      </Button>
    </div>
  );
}
