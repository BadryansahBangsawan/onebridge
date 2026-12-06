import { kindColor } from "../lib/entities";

/** Provider mark placeholder: the provider's initials on its accent, as the comp's logo tile. */
export function ProviderLogo({ kind, name, size = 36 }: { kind: string; name: string; size?: number }) {
  const letters =
    name
      .replace(/[^A-Za-z0-9]/g, "")
      .slice(0, 2)
      .toUpperCase() || "?";
  return (
    <span
      aria-hidden
      className="grid shrink-0 place-items-center rounded-[10px] font-semibold"
      style={{
        width: size,
        height: size,
        background: "var(--color-raise)",
        color: kindColor(kind),
        fontSize: Math.round(size * 0.42),
        border: "1px solid var(--color-line-2)",
      }}
    >
      {letters}
    </span>
  );
}
