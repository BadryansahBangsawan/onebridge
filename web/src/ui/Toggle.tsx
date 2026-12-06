/** Accessible on/off switch styled like the comp's 36×20 toggle. */
export function Toggle({
  checked,
  onChange,
  label,
  disabled,
}: {
  checked: boolean;
  onChange: (next: boolean) => void;
  label: string;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={`inline-flex h-5 w-9 shrink-0 items-center rounded-full p-0.5 transition-colors duration-150 disabled:cursor-not-allowed disabled:opacity-50 ${
        checked ? "justify-end bg-lime" : "justify-start bg-line-2"
      }`}
    >
      <span
        aria-hidden
        className={`size-4 rounded-full ${checked ? "bg-ink" : "bg-fg-3"} transition-colors duration-150`}
      />
    </button>
  );
}
