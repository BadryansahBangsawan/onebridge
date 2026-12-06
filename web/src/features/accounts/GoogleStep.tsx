import { useMutation } from "@tanstack/react-query";
import { ArrowLeft, ExternalLink, Loader2 } from "lucide-react";
import { type FormEvent, useState } from "react";
import { api, type LoginStart } from "../../lib/api";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { Field, TextArea, TextInput } from "../../ui/Fields";
import { errorText } from "../../ui/States";
import { useShell } from "../shell/ShellContext";
import { antigravityPasteError, geminiPasteError } from "./paste";

/** Login with Google (popup) plus the paste fallback, for Gemini and Antigravity. */
export function GoogleStep({
  provider,
  providerLabel,
  onBack,
  onStarted,
  onDone,
}: {
  provider: "gemini" | "antigravity";
  providerLabel: string;
  onBack: () => void;
  onStarted: (start: LoginStart) => void;
  onDone: () => void;
}) {
  const { caps } = useShell();
  const gemini = provider === "gemini";
  const [label, setLabel] = useState("");
  const [name, setName] = useState(providerLabel);
  const [proxy, setProxy] = useState("");
  const [paste, setPaste] = useState("");
  const [touched, setTouched] = useState(false);

  const start = useMutation({
    mutationFn: () => api.loginFlows.start({ provider }),
    onSuccess: onStarted,
  });
  const launch = useOnce(() => start.mutateAsync());

  const create = useMutation({
    mutationFn: () =>
      api.accounts.create({
        provider,
        name: name.trim(),
        label: label.trim() || undefined,
        secret: paste.trim(),
        proxy_url: proxy.trim() || undefined,
      }),
    onSuccess: onDone,
  });
  const send = useOnce(() => create.mutateAsync());

  const pasteError = touched ? (gemini ? geminiPasteError(paste) : antigravityPasteError(paste)) : null;
  const nameError = touched && !name.trim() ? "Name the account so you can tell it apart later." : null;

  function submit(e: FormEvent) {
    e.preventDefault();
    setTouched(true);
    if (!name.trim() || (gemini ? geminiPasteError(paste) : antigravityPasteError(paste))) return;
    void send();
  }

  return (
    <div className="flex flex-col gap-4">
      <p className="text-[13px] text-fg-2">
        {gemini
          ? "Sign in to Gemini with Google. OneBridge opens a Chrome window on the Mac and copies the cookies once the Gemini page has loaded."
          : "Sign in to Antigravity with Google. OneBridge opens a Chrome window on the Mac and keeps the refresh token after you approve access."}
      </p>

      {caps.browser_login ? (
        <Button
          variant="primary"
          onClick={() => void launch()}
          disabled={start.isPending}
          busy={start.isPending}
        >
          {start.isPending ? <Loader2 size={15} className="animate-spin" /> : <ExternalLink size={15} />}
          {start.isPending ? "Opening Chrome…" : "Login with Google"}
        </Button>
      ) : (
        <div
          role="note"
          className="rounded-xl border border-line bg-panel-2 px-3 py-2.5 text-xs leading-relaxed text-fg-2"
        >
          This dashboard runs on another machine, so it can't open Chrome here. Open the OneBridge dashboard
          on the Mac to use Login with Google, or paste the {gemini ? "cookies" : "refresh-token JSON"} below.
        </div>
      )}

      {start.isError && (
        <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
          {errorText(start.error)}
        </p>
      )}

      <div className="flex items-center gap-3 text-xs text-fg-3">
        <span className="h-px flex-1 bg-line" />
        or paste {gemini ? "the cookies" : "the refresh-token JSON"}
        <span className="h-px flex-1 bg-line" />
      </div>

      <form onSubmit={submit} noValidate className="flex flex-col gap-4">
        <div className="grid gap-3 sm:grid-cols-2">
          <Field label="Name" error={nameError ?? undefined}>
            {(ids) => (
              <TextInput {...ids} value={name} onChange={(e) => setName(e.target.value)} autoComplete="off" />
            )}
          </Field>
          <Field label="Label" hint="Optional, shown on the card.">
            {(ids) => (
              <TextInput
                {...ids}
                value={label}
                onChange={(e) => setLabel(e.target.value)}
                autoComplete="off"
              />
            )}
          </Field>
        </div>
        <Field
          label={gemini ? "Cookies" : "Refresh-token JSON"}
          error={pasteError ?? undefined}
          hint={
            gemini
              ? "The Cookie header, the F12 cookie table, or a gsb credential JSON. It needs SAPISID, __Secure-1PSID, HSID, __Secure-1PSIDTS and OSID."
              : "The JSON with refresh_token from the Antigravity sign-in, including email when you have it."
          }
        >
          {(ids) => (
            <TextArea
              {...ids}
              value={paste}
              onChange={(e) => setPaste(e.target.value)}
              rows={gemini ? 5 : 4}
              placeholder={
                gemini ? "SAPISID=…; __Secure-1PSID=…; HSID=…" : '{"refresh_token":"1//…","email":"…"}'
              }
              className="num text-xs"
              autoComplete="off"
              spellCheck={false}
            />
          )}
        </Field>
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

        {create.isError && (
          <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
            {errorText(create.error)}
          </p>
        )}

        <div className="flex justify-between gap-2">
          <Button variant="ghost" onClick={onBack}>
            <ArrowLeft size={15} />
            Back
          </Button>
          <Button variant="primary" type="submit" disabled={create.isPending} busy={create.isPending}>
            {create.isPending ? "Checking…" : "Add account"}
          </Button>
        </div>
      </form>
    </div>
  );
}
