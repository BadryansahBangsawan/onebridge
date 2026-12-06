import type { InputHTMLAttributes, ReactNode, SelectHTMLAttributes, TextareaHTMLAttributes } from "react";
import { useId } from "react";

const CONTROL =
  "w-full rounded-xl border border-line-2 bg-panel-2 text-sm placeholder:text-fg-3 focus:border-lime/50 focus:outline-none aria-[invalid=true]:border-bad/60";

export function Field({
  label,
  error,
  hint,
  children,
}: {
  label: string;
  error?: string;
  hint?: string;
  children: (ids: { id: string; described: string | undefined; invalid: boolean }) => ReactNode;
}) {
  const id = useId();
  const errId = useId();
  const hintId = useId();
  const described = error ? errId : hint ? hintId : undefined;
  return (
    <div className="flex flex-col gap-1.5">
      <label htmlFor={id} className="text-[13px] font-medium">
        {label}
      </label>
      {children({ id, described, invalid: !!error })}
      {error ? (
        <p id={errId} className="text-xs text-bad">
          {error}
        </p>
      ) : hint ? (
        <p id={hintId} className="text-xs text-fg-3">
          {hint}
        </p>
      ) : null}
    </div>
  );
}

export function TextInput({
  invalid,
  described,
  className = "",
  ...rest
}: InputHTMLAttributes<HTMLInputElement> & { invalid?: boolean; described?: string }) {
  return (
    <input
      aria-invalid={invalid || undefined}
      aria-describedby={described}
      className={`h-10 px-3 ${CONTROL} ${className}`}
      {...rest}
    />
  );
}

export function TextArea({
  invalid,
  described,
  className = "",
  ...rest
}: TextareaHTMLAttributes<HTMLTextAreaElement> & { invalid?: boolean; described?: string }) {
  return (
    <textarea
      aria-invalid={invalid || undefined}
      aria-describedby={described}
      className={`px-3 py-2 ${CONTROL} ${className}`}
      {...rest}
    />
  );
}

export function Select({
  invalid,
  described,
  className = "",
  children,
  ...rest
}: SelectHTMLAttributes<HTMLSelectElement> & { invalid?: boolean; described?: string }) {
  return (
    <select
      aria-invalid={invalid || undefined}
      aria-describedby={described}
      className={`h-10 px-3 ${CONTROL} ${className}`}
      {...rest}
    >
      {children}
    </select>
  );
}
