import antigravityLogo from "../assets/logos/antigravity.png";
import commandcodeLogo from "../assets/logos/commandcode.png";
import freecodeLogo from "../assets/logos/freecode.png";
import freepiLogo from "../assets/logos/freepi.png";
import geminiLogo from "../assets/logos/gemini.png";
import kiloLogo from "../assets/logos/kilo.png";
import opencodeLogo from "../assets/logos/opencode.png";
import { ProviderAvatar } from "../components/ProviderAvatar";
import type { ProviderProfile } from "../lib/api";

const FRAMED_LOGO: Record<string, { src: string; insetClass: string }> = {
  gemini: { src: geminiLogo, insetClass: "size-[64%]" },
  antigravity: { src: antigravityLogo, insetClass: "size-[68%]" },
  commandcode: { src: commandcodeLogo, insetClass: "size-[64%]" },
};

const FULL_LOGO: Record<string, string> = {
  freepi: freepiLogo,
  freecode: freecodeLogo,
};

/** Brand tile matching Pairdraw v2 logos, with ProviderAvatar templates/uploads/initials for custom or profiled providers. */
export function ProviderLogo({
  kind,
  name,
  profile,
  size = 36,
}: {
  kind: string;
  name: string;
  profile?: ProviderProfile | null;
  size?: number;
}) {
  const radius = Math.max(7, Math.round(size * 0.27));
  const hasExplicitProfile = Boolean(
    profile && (profile.avatar !== "letter" || (profile.avatar === "letter" && profile.color)),
  );
  const isBuiltinBrand = kind === "free" || kind in FRAMED_LOGO || kind in FULL_LOGO;

  if (!isBuiltinBrand || hasExplicitProfile) {
    return <ProviderAvatar name={name} kind={kind} profile={profile} size={size} />;
  }

  if (kind === "free") {
    const mini = Math.max(14, Math.round(size * 0.72));
    const miniRadius = Math.max(5, Math.round(mini * 0.28));
    return (
      <span aria-hidden className="relative block shrink-0" style={{ width: size, height: size }}>
        <img
          src={opencodeLogo}
          alt=""
          className="absolute top-0 left-0 object-cover"
          style={{ width: mini, height: mini, borderRadius: miniRadius }}
        />
        <img
          src={kiloLogo}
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
        className="grid shrink-0 place-items-center overflow-hidden bg-raise"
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
        className="block shrink-0 overflow-hidden bg-raise"
        style={{ width: size, height: size, borderRadius: radius }}
      >
        <img src={full} alt="" className="size-full object-cover" />
      </span>
    );
  }

  return <ProviderAvatar name={name} kind={kind} profile={profile} size={size} />;
}
