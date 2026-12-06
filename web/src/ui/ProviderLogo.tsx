import antigravityLogo from "../assets/logos/antigravity.png";
import commandcodeLogo from "../assets/logos/commandcode.png";
import freecodeLogo from "../assets/logos/freecode.png";
import freepiLogo from "../assets/logos/freepi.png";
import geminiLogo from "../assets/logos/gemini.png";
import kiloLogo from "../assets/logos/kilo.png";
import opencodeLogo from "../assets/logos/opencode.png";
import { initials, kindColor } from "../lib/entities";

const FRAMED_LOGO: Record<string, { src: string; insetClass: string }> = {
  gemini: { src: geminiLogo, insetClass: "size-[64%]" },
  antigravity: { src: antigravityLogo, insetClass: "size-[68%]" },
};

const FULL_LOGO: Record<string, string> = {
  freepi: freepiLogo,
  freecode: freecodeLogo,
  commandcode: commandcodeLogo,
};

/** Brand tile matching Pairdraw v2 logos, with initials fallback for custom providers. */
export function ProviderLogo({ kind, name, size = 36 }: { kind: string; name: string; size?: number }) {
  const radius = Math.max(7, Math.round(size * 0.27));

  if (kind === "free") {
    const mini = Math.max(14, Math.round(size * 0.62));
    const miniRadius = Math.max(4, Math.round(mini * 0.28));
    return (
      <span aria-hidden className="relative inline-block shrink-0" style={{ width: size, height: size }}>
        <img
          src={kiloLogo}
          alt=""
          className="absolute top-0 left-0 object-cover ring-1 ring-panel"
          style={{ width: mini, height: mini, borderRadius: miniRadius }}
        />
        <img
          src={opencodeLogo}
          alt=""
          className="absolute right-0 bottom-0 object-cover ring-2 ring-panel"
          style={{ width: mini, height: mini, borderRadius: miniRadius }}
        />
      </span>
    );
  }

  const framed = FRAMED_LOGO[kind];
  if (framed) {
    return (
      <span
        aria-hidden
        className="grid shrink-0 place-items-center overflow-hidden border border-line-2/80 bg-raise"
        style={{ width: size, height: size, borderRadius: radius }}
      >
        <img src={framed.src} alt="" className={`${framed.insetClass} object-contain`} />
      </span>
    );
  }

  const full = FULL_LOGO[kind];
  if (full) {
    return (
      <span
        aria-hidden
        className="inline-block shrink-0 overflow-hidden bg-raise"
        style={{ width: size, height: size, borderRadius: radius }}
      >
        <img src={full} alt="" className="size-full object-cover" />
      </span>
    );
  }

  return (
    <span
      aria-hidden
      className="grid shrink-0 place-items-center border border-line-2 bg-raise font-semibold"
      style={{
        width: size,
        height: size,
        borderRadius: radius,
        color: kindColor(kind),
        fontSize: Math.round(size * 0.4),
      }}
    >
      {initials(name)}
    </span>
  );
}
