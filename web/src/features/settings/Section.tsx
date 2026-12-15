import type { ReactNode } from "react";
import { Button } from "../../ui/Button";
import { Field, TextInput } from "../../ui/Fields";
import { errorText } from "../../ui/States";

/** One Settings card: id for anchors, a title, an optional explanation and the form. */
export function Section({
  id,
  title,
  description,
  headerAction,
  children,
  className = "",
}: {
  id: string;
  title: string;
  description?: ReactNode;
  headerAction?: ReactNode;
  children: ReactNode;
  className?: string;
}) {
  return (
    <section className={`panel p-5 sm:p-[22px] ${className}`} aria-labelledby={`${id}-title`}>
      <div className="flex flex-wrap items-start justify-between gap-x-3 gap-y-2">
        <div className="min-w-[140px] flex-1">
          <h2 id={`${id}-title`} className="text-[15.5px] font-semibold">
            {title}
          </h2>
          {description && <p className="mt-1 text-[12.5px] leading-relaxed text-fg-3">{description}</p>}
        </div>
        {headerAction && <div className="max-w-full shrink-0">{headerAction}</div>}
      </div>
      <div className="mt-4">{children}</div>
    </section>
  );
}

/** Right-aligned save bar; `saved` clears as soon as the form changes (call reset on change). */
export function FormFooter({
  onSave,
  pending,
  saved,
  error,
  disabled,
  label = "Save",
  submit = false,
}: {
  onSave?: () => void;
  pending: boolean;
  saved: boolean;
  error: unknown;
  disabled?: boolean;
  label?: string;
  submit?: boolean;
}) {
  return (
    <div className="mt-4 flex flex-wrap items-center justify-end gap-3 border-t border-line pt-4">
      {saved && (
        <span role="status" className="text-xs text-ok">
          Saved
        </span>
      )}
      {error != null && (
        <span role="alert" className="text-right text-xs text-bad">
          {errorText(error)}
        </span>
      )}
      <Button
        variant="primary"
        type={submit ? "submit" : "button"}
        onClick={submit ? undefined : onSave}
        disabled={disabled || pending}
        busy={pending}
      >
        {pending ? "Saving…" : label}
      </Button>
    </div>
  );
}

/** A write-only secret: the stored value never leaves the server, only its hint is shown. */
export function SecretField({
  label,
  set,
  hint,
  value,
  error,
  onChange,
}: {
  label: string;
  set: boolean;
  hint?: string;
  value: string;
  error?: string;
  onChange: (v: string) => void;
}) {
  return (
    <Field
      label={label}
      hint={`${set ? `Stored${hint ? ` (•••${hint})` : ""}.` : "Not set."} Leave blank to keep it unchanged.`}
      error={error}
    >
      {({ id, described, invalid }) => (
        <TextInput
          id={id}
          described={described}
          invalid={invalid}
          type="password"
          autoComplete="new-password"
          spellCheck={false}
          value={value}
          onChange={(e) => onChange(e.target.value)}
          placeholder={set ? "••••••••" : "Paste a new secret"}
        />
      )}
    </Field>
  );
}

/** Compact error inside a card: the message plus Retry, so one broken section doesn't blank the page. */
export function LoadError({
  error,
  onRetry,
  retrying,
}: {
  error: unknown;
  onRetry: () => void;
  retrying?: boolean;
}) {
  return (
    <div role="alert" className="flex flex-wrap items-center justify-between gap-3">
      <p className="text-[13px] text-fg-2">{errorText(error)}</p>
      <Button size="sm" onClick={onRetry} disabled={retrying} busy={retrying}>
        Retry
      </Button>
    </div>
  );
}
