import { useMutation, useQueryClient } from "@tanstack/react-query";
import { createFileRoute, redirect, useNavigate } from "@tanstack/react-router";
import { Eye, EyeOff } from "lucide-react";
import { type FormEvent, useEffect, useId, useState } from "react";
import { ApiError, api } from "../lib/api";
import { capabilitiesQuery } from "../lib/queries";
import { safeRedirect } from "../lib/redirect";
import { useOnce } from "../lib/useOnce";
import { Button } from "../ui/Button";
import { Mark } from "../ui/Mark";
import { errorText } from "../ui/States";

export const Route = createFileRoute("/login")({
  validateSearch: (s: Record<string, unknown>): { redirect?: string; reason?: "expired" } => ({
    ...(typeof s.redirect === "string" ? { redirect: s.redirect } : {}),
    ...(s.reason === "expired" ? { reason: "expired" as const } : {}),
  }),
  beforeLoad: async ({ context, search }) => {
    // Already allowed in (loopback, or a live session): skip the form.
    const ok = await context.queryClient.fetchQuery(capabilitiesQuery).then(
      () => true,
      () => false,
    );
    if (ok) throw redirect({ href: safeRedirect(search.redirect) });
  },
  component: Login,
});

function loginError(err: unknown): string {
  if (err instanceof ApiError && err.status === 401) return "That admin key isn't right.";
  if (err instanceof ApiError && err.status === 429)
    return `Too many attempts. Try again in ${err.retryAfter ?? 60} seconds.`;
  return errorText(err);
}

function Login() {
  const search = Route.useSearch();
  const navigate = useNavigate();
  const qc = useQueryClient();
  const [key, setKey] = useState("");
  const [show, setShow] = useState(false);
  const [empty, setEmpty] = useState(false);
  const inputId = useId();
  const errId = useId();

  useEffect(() => {
    document.title = "Sign in · OneBridge";
  }, []);

  const login = useMutation({
    mutationFn: () => api.login(key.trim()),
    onSuccess: async () => {
      await qc.invalidateQueries({ queryKey: ["capabilities"] });
      await navigate({ href: safeRedirect(search.redirect), replace: true });
    },
  });

  const send = useOnce(() => login.mutateAsync());

  function submit(e: FormEvent) {
    e.preventDefault();
    if (!key.trim()) return setEmpty(true);
    void send();
  }

  const message =
    empty && !key.trim() ? "Enter the admin key." : login.isError ? loginError(login.error) : null;

  return (
    <main className="relative isolate grid min-h-dvh place-items-center p-5">
      <div
        aria-hidden
        className="pointer-events-none absolute inset-x-0 top-[-200px] -z-10 mx-auto h-[600px] max-w-[900px] bg-[radial-gradient(ellipse_420px_300px_at_50%_50%,rgb(212_255_58/0.1),transparent)]"
      />
      <form onSubmit={submit} noValidate className="panel w-full max-w-[400px] p-7">
        <div className="flex items-center gap-2.5">
          <Mark />
          <span className="text-base font-semibold">OneBridge</span>
        </div>
        <h1 className="mt-7 text-[22px] font-semibold tracking-[-0.02em]">Sign in</h1>
        {search.reason === "expired" && (
          <p
            role="status"
            className="mt-5 rounded-xl border border-line-2 bg-panel-2 px-3.5 py-2.5 text-xs leading-relaxed text-fg-2"
          >
            Your session expired. Sign in again.
          </p>
        )}
        <label htmlFor={inputId} className="mt-5 block text-[13px] font-medium">
          Admin key
        </label>
        <div className="relative mt-1.5">
          <input
            id={inputId}
            type={show ? "text" : "password"}
            value={key}
            onChange={(e) => setKey(e.target.value)}
            autoComplete="current-password"
            // biome-ignore lint/a11y/noAutofocus: the page has one field and nothing else to do
            autoFocus
            spellCheck={false}
            placeholder="Paste admin key…"
            aria-invalid={!!message}
            aria-describedby={message ? errId : undefined}
            className="h-11 w-full rounded-xl border border-line-2 bg-panel-2 pr-11 pl-3.5 text-sm num placeholder:text-fg-3 focus:border-lime/50 focus:outline-none aria-[invalid=true]:border-bad/60"
          />
          <button
            type="button"
            onClick={() => setShow((s) => !s)}
            aria-label={show ? "Hide admin key" : "Show admin key"}
            aria-pressed={show}
            className="absolute top-1/2 right-1.5 grid size-8 -translate-y-1/2 place-items-center rounded-lg text-fg-3 hover:text-fg"
          >
            {show ? <EyeOff size={16} /> : <Eye size={16} />}
          </button>
        </div>
        {message && (
          <p id={errId} role="alert" className="mt-2 text-xs text-bad">
            {message}
          </p>
        )}
        <Button
          variant="primary"
          type="submit"
          className="mt-5 w-full"
          disabled={login.isPending}
          busy={login.isPending}
        >
          {login.isPending ? "Signing in…" : "Sign in"}
        </Button>
        <p className="mt-5 text-xs leading-relaxed text-fg-2">
          The admin key is <code className="text-fg">ONEBRIDGE_ADMIN_KEY</code> in the host's{" "}
          <code className="text-fg">~/.onebridge/config.env</code>.
        </p>
      </form>
    </main>
  );
}
