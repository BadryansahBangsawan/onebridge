import { useState } from "react";
import { type AvatarKind, type AvatarTemplateId, adminPath, type ProviderProfile } from "../lib/api";
import { initials, kindColor } from "../lib/entities";

export interface AvatarTemplateMeta {
  id: AvatarTemplateId;
  label: string;
  defaultColor: string;
  defaultBg: string;
}

export const AVATAR_TEMPLATES: readonly AvatarTemplateMeta[] = [
  { id: "neko", label: "Neko", defaultColor: "#FFB86B", defaultBg: "#2A1F14" },
  { id: "kitsune", label: "Kitsune", defaultColor: "#FF7A45", defaultBg: "#2B1810" },
  { id: "usagi", label: "Usagi", defaultColor: "#FF9EC7", defaultBg: "#2A1620" },
  { id: "kuma", label: "Kuma", defaultColor: "#C08A5B", defaultBg: "#241A12" },
  { id: "kero", label: "Kero", defaultColor: "#6EE7A0", defaultBg: "#132419" },
  { id: "robo", label: "Robo", defaultColor: "#7DD3FC", defaultBg: "#11202A" },
  { id: "hantu", label: "Hantu", defaultColor: "#E9E7FF", defaultBg: "#1D1B2A" },
  { id: "slime", label: "Slime", defaultColor: "#D4FF3A", defaultBg: "#1C1E14" },
  { id: "tako", label: "Tako", defaultColor: "#FF6B8B", defaultBg: "#2A1219" },
  { id: "fukuro", label: "Fukuro", defaultColor: "#A78BFA", defaultBg: "#1E1830" },
  { id: "kumo", label: "Kumo", defaultColor: "#A5B4FC", defaultBg: "#171A2B" },
  { id: "saboten", label: "Saboten", defaultColor: "#4ADE80", defaultBg: "#122318" },
] as const;

export const AVATAR_COLORS: readonly { hex: string; label: string }[] = [
  { hex: "#FF7A45", label: "Orange" },
  { hex: "#FFB86B", label: "Amber" },
  { hex: "#F5D547", label: "Yellow" },
  { hex: "#D4FF3A", label: "Lime" },
  { hex: "#4ADE80", label: "Green" },
  { hex: "#7DD3FC", label: "Sky" },
  { hex: "#A5B4FC", label: "Indigo" },
  { hex: "#A78BFA", label: "Violet" },
  { hex: "#FF9EC7", label: "Pink" },
  { hex: "#E9E7FF", label: "Lavender" },
];

const TEMPLATE_BY_ID = new Map<AvatarTemplateId, AvatarTemplateMeta>(AVATAR_TEMPLATES.map((t) => [t.id, t]));

export function avatarLabel(avatar: AvatarKind): string {
  if (avatar === "letter") return "Letter";
  if (avatar === "upload") return "Uploaded image";
  return TEMPLATE_BY_ID.get(avatar)?.label ?? avatar;
}

function parseHexRgb(hex: string): [number, number, number] | null {
  const m = /^#([0-9a-f]{6})$/i.exec(hex.trim());
  if (!m?.[1]) return null;
  const n = Number.parseInt(m[1], 16);
  return [(n >> 16) & 0xff, (n >> 8) & 0xff, n & 0xff];
}

function mixHex(fgHex: string, bgHex: string, ratio: number): string {
  const fg = parseHexRgb(fgHex);
  const bg = parseHexRgb(bgHex);
  if (!fg || !bg) return bgHex;
  const r = Math.round(fg[0] * ratio + bg[0] * (1 - ratio));
  const g = Math.round(fg[1] * ratio + bg[1] * (1 - ratio));
  const b = Math.round(fg[2] * ratio + bg[2] * (1 - ratio));
  return `#${((1 << 24) | (r << 16) | (g << 8) | b).toString(16).slice(1).toUpperCase()}`;
}

function templateBg(meta: AvatarTemplateMeta, chosenColor: string | null | undefined): string {
  if (!chosenColor || chosenColor.toUpperCase() === meta.defaultColor.toUpperCase()) {
    return meta.defaultBg;
  }
  return mixHex(chosenColor, "#0C0C0E", 0.14);
}

function resolveImageUrl(url: string | null | undefined): string | null {
  if (!url) return null;
  if (url.startsWith("/api/admin/")) return adminPath(url);
  return url;
}

function TemplateArtwork({ id, color }: { id: AvatarTemplateId; color: string }) {
  switch (id) {
    case "neko":
      return (
        <>
          <g transform="translate(13.71, 10.29)">
            <path d="M0 19.42L3.43 0L16 9.14L0 19.42Z" fill={color} />
          </g>
          <g transform="translate(34.29, 10.29)">
            <path d="M16 19.42L12.57 0L0 9.14L16 19.42Z" fill={color} />
          </g>
          <g transform="translate(17.71, 14.86)">
            <path d="M0 9.14L1.15 0L7.43 5.14L0 9.14Z" fill="#FF8FB1" />
          </g>
          <g transform="translate(38.86, 14.86)">
            <path d="M7.43 9.14L6.28 0L0 5.14L7.43 9.14Z" fill="#FF8FB1" />
          </g>
          <g transform="translate(11.43, 17.14)">
            <rect width="41.14" height="37.71" rx="17.14" ry="17.14" fill={color} />
          </g>
          <g transform="translate(23.43, 33.14)">
            <ellipse cx="2.57" cy="3.14" rx="2.57" ry="3.14" fill="#0A0A0B" />
          </g>
          <g transform="translate(35.43, 33.14)">
            <ellipse cx="2.57" cy="3.14" rx="2.57" ry="3.14" fill="#0A0A0B" />
          </g>
          <g transform="translate(24.69, 34.06)">
            <ellipse cx="0.91" cy="0.91" rx="0.91" ry="0.91" fill="#FFFFFF" />
          </g>
          <g transform="translate(36.69, 34.06)">
            <ellipse cx="0.91" cy="0.91" rx="0.91" ry="0.91" fill="#FFFFFF" />
          </g>
          <g transform="translate(16.57, 38.86)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
          <g transform="translate(40.57, 38.86)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
          <g transform="translate(28.57, 41.14)">
            <path
              d="M0 0C2.29 2.29 4.57 2.29 6.86 0"
              fill="none"
              stroke="#0A0A0B"
              strokeWidth="2.06"
              strokeLinecap="round"
            />
          </g>
        </>
      );
    case "kitsune":
      return (
        <>
          <g transform="translate(12.57, 6.86)">
            <path d="M0 24L2.29 0L18.29 12.57L0 24Z" fill={color} />
          </g>
          <g transform="translate(33.14, 6.86)">
            <path d="M18.29 24L16 0L0 12.57L18.29 24Z" fill={color} />
          </g>
          <g transform="translate(16.57, 12.57)" opacity="0.85">
            <path d="M0 11.43L0.57 0L8.57 6.86L0 11.43Z" fill="#0A0A0B" />
          </g>
          <g transform="translate(38.86, 12.57)" opacity="0.85">
            <path d="M8.57 11.43L8 0L0 6.86L8.57 11.43Z" fill="#0A0A0B" />
          </g>
          <g transform="translate(11.43, 17.14)">
            <rect width="41.14" height="37.71" rx="17.14" ry="17.14" fill={color} />
          </g>
          <g transform="translate(19.43, 37.71)">
            <ellipse cx="12.57" cy="8.57" rx="12.57" ry="8.57" fill="#FFF4EA" />
          </g>
          <g transform="translate(23.43, 32)">
            <ellipse cx="2.57" cy="3.14" rx="2.57" ry="3.14" fill="#0A0A0B" />
          </g>
          <g transform="translate(35.43, 32)">
            <ellipse cx="2.57" cy="3.14" rx="2.57" ry="3.14" fill="#0A0A0B" />
          </g>
          <g transform="translate(24.69, 32.91)">
            <ellipse cx="0.91" cy="0.91" rx="0.91" ry="0.91" fill="#FFFFFF" />
          </g>
          <g transform="translate(36.69, 32.91)">
            <ellipse cx="0.91" cy="0.91" rx="0.91" ry="0.91" fill="#FFFFFF" />
          </g>
          <g transform="translate(16.57, 37.71)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
          <g transform="translate(40.57, 37.71)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
          <g transform="translate(28.57, 40)">
            <path
              d="M0 0C2.29 2.29 4.57 2.29 6.86 0"
              fill="none"
              stroke="#0A0A0B"
              strokeWidth="2.06"
              strokeLinecap="round"
            />
          </g>
        </>
      );
    case "usagi":
      return (
        <>
          <g transform="translate(18.29, 2.29)">
            <rect width="9.14" height="25.14" rx="4.57" ry="4.57" fill={color} />
          </g>
          <g transform="translate(36.57, 2.29)">
            <rect width="9.14" height="25.14" rx="4.57" ry="4.57" fill={color} />
          </g>
          <g transform="translate(21.14, 5.71)">
            <rect width="3.43" height="16" rx="1.71" ry="1.71" fill="#FF8FB1" />
          </g>
          <g transform="translate(39.43, 5.71)">
            <rect width="3.43" height="16" rx="1.71" ry="1.71" fill="#FF8FB1" />
          </g>
          <g transform="translate(11.43, 19.43)">
            <rect width="41.14" height="35.43" rx="17.14" ry="17.14" fill={color} />
          </g>
          <g transform="translate(23.43, 34.29)">
            <ellipse cx="2.57" cy="3.14" rx="2.57" ry="3.14" fill="#0A0A0B" />
          </g>
          <g transform="translate(35.43, 34.29)">
            <ellipse cx="2.57" cy="3.14" rx="2.57" ry="3.14" fill="#0A0A0B" />
          </g>
          <g transform="translate(24.69, 35.2)">
            <ellipse cx="0.91" cy="0.91" rx="0.91" ry="0.91" fill="#FFFFFF" />
          </g>
          <g transform="translate(36.69, 35.2)">
            <ellipse cx="0.91" cy="0.91" rx="0.91" ry="0.91" fill="#FFFFFF" />
          </g>
          <g transform="translate(16.57, 40)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
          <g transform="translate(40.57, 40)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
          <g transform="translate(28.57, 42.29)">
            <path
              d="M0 0C2.29 2.28 4.57 2.28 6.86 0"
              fill="none"
              stroke="#0A0A0B"
              strokeWidth="2.06"
              strokeLinecap="round"
            />
          </g>
        </>
      );
    case "kuma":
      return (
        <>
          <g transform="translate(10.29, 11.43)">
            <ellipse cx="7.43" cy="7.43" rx="7.43" ry="7.43" fill={color} />
          </g>
          <g transform="translate(38.86, 11.43)">
            <ellipse cx="7.43" cy="7.43" rx="7.43" ry="7.43" fill={color} />
          </g>
          <g transform="translate(13.71, 14.86)" opacity="0.25">
            <ellipse cx="4" cy="4" rx="4" ry="4" fill="#0A0A0B" />
          </g>
          <g transform="translate(42.29, 14.86)" opacity="0.25">
            <ellipse cx="4" cy="4" rx="4" ry="4" fill="#0A0A0B" />
          </g>
          <g transform="translate(11.43, 17.14)">
            <rect width="41.14" height="37.71" rx="18.29" ry="18.29" fill={color} />
          </g>
          <g transform="translate(24, 37.71)">
            <ellipse cx="8" cy="5.71" rx="8" ry="5.71" fill="#F4E4D4" />
          </g>
          <g transform="translate(23.43, 30.86)">
            <ellipse cx="2.57" cy="3.14" rx="2.57" ry="3.14" fill="#0A0A0B" />
          </g>
          <g transform="translate(35.43, 30.86)">
            <ellipse cx="2.57" cy="3.14" rx="2.57" ry="3.14" fill="#0A0A0B" />
          </g>
          <g transform="translate(24.69, 31.77)">
            <ellipse cx="0.91" cy="0.91" rx="0.91" ry="0.91" fill="#FFFFFF" />
          </g>
          <g transform="translate(36.69, 31.77)">
            <ellipse cx="0.91" cy="0.91" rx="0.91" ry="0.91" fill="#FFFFFF" />
          </g>
          <g transform="translate(16.57, 36.57)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
          <g transform="translate(40.57, 36.57)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
          <g transform="translate(28.57, 38.86)">
            <path
              d="M0 0C2.29 2.29 4.57 2.29 6.86 0"
              fill="none"
              stroke="#0A0A0B"
              strokeWidth="2.06"
              strokeLinecap="round"
            />
          </g>
        </>
      );
    case "kero":
      return (
        <>
          <g transform="translate(12.57, 10.29)">
            <ellipse cx="8.57" cy="8.57" rx="8.57" ry="8.57" fill={color} />
          </g>
          <g transform="translate(34.29, 10.29)">
            <ellipse cx="8.57" cy="8.57" rx="8.57" ry="8.57" fill={color} />
          </g>
          <g transform="translate(9.14, 20.57)">
            <rect width="45.71" height="33.14" rx="16" ry="16" fill={color} />
          </g>
          <g transform="translate(15.43, 13.71)">
            <ellipse cx="5.71" cy="5.71" rx="5.71" ry="5.71" fill="#FFFFFF" />
          </g>
          <g transform="translate(37.14, 13.71)">
            <ellipse cx="5.71" cy="5.71" rx="5.71" ry="5.71" fill="#FFFFFF" />
          </g>
          <g transform="translate(18.86, 17.14)">
            <ellipse cx="2.57" cy="2.86" rx="2.57" ry="2.86" fill="#0A0A0B" />
          </g>
          <g transform="translate(40.57, 17.14)">
            <ellipse cx="2.57" cy="2.86" rx="2.57" ry="2.86" fill="#0A0A0B" />
          </g>
          <g transform="translate(14.86, 35.43)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
          <g transform="translate(42.29, 35.43)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
          <g transform="translate(22.86, 35.43)">
            <path
              d="M0 0C6.09 5.33 12.19 5.33 18.28 0"
              fill="none"
              stroke="#0A0A0B"
              strokeWidth="2.06"
              strokeLinecap="round"
            />
          </g>
        </>
      );
    case "robo":
      return (
        <>
          <g transform="translate(32, 9.14)">
            <path d="M0 9.15L0 0" fill="none" stroke="#0A0A0B" strokeWidth="2.29" strokeLinecap="round" />
          </g>
          <g transform="translate(28, 4)">
            <ellipse cx="4" cy="4" rx="4" ry="4" fill="#FF5D5D" />
          </g>
          <g transform="translate(6.86, 28.57)" opacity="0.6">
            <rect width="5.71" height="11.43" rx="2.29" ry="2.29" fill="#0A0A0B" />
          </g>
          <g transform="translate(51.43, 28.57)" opacity="0.6">
            <rect width="5.71" height="11.43" rx="2.29" ry="2.29" fill="#0A0A0B" />
          </g>
          <g transform="translate(11.43, 17.14)">
            <rect width="41.14" height="36.57" rx="10.29" ry="10.29" fill={color} />
          </g>
          <g transform="translate(17.14, 24)">
            <rect width="29.71" height="18.29" rx="6.86" ry="6.86" fill="#0A0A0B" />
          </g>
          <g transform="translate(21.71, 29.71)">
            <rect width="6.86" height="6.86" rx="1.71" ry="1.71" fill="#D4FF3A" />
          </g>
          <g transform="translate(35.43, 29.71)">
            <rect width="6.86" height="6.86" rx="1.71" ry="1.71" fill="#D4FF3A" />
          </g>
          <g transform="translate(27.43, 48)">
            <path d="M0 0L9.14 0" fill="none" stroke="#0A0A0B" strokeWidth="2.06" strokeLinecap="round" />
          </g>
        </>
      );
    case "hantu":
      return (
        <>
          <g transform="translate(12.57, 12.57)">
            <path
              d="M0 41.14L0 19.43C0 6.86 8 0 19.43 0C30.86 0 38.86 6.86 38.86 19.43L38.86 41.14L32.57 36.57L26.29 41.14L19.43 36.57L12.57 41.14L6.29 36.57L0 41.14Z"
              fill={color}
            />
          </g>
          <g transform="translate(23.43, 29.71)">
            <ellipse cx="2.57" cy="3.14" rx="2.57" ry="3.14" fill="#0A0A0B" />
          </g>
          <g transform="translate(35.43, 29.71)">
            <ellipse cx="2.57" cy="3.14" rx="2.57" ry="3.14" fill="#0A0A0B" />
          </g>
          <g transform="translate(24.69, 30.63)">
            <ellipse cx="0.91" cy="0.91" rx="0.91" ry="0.91" fill="#FFFFFF" />
          </g>
          <g transform="translate(36.69, 30.63)">
            <ellipse cx="0.91" cy="0.91" rx="0.91" ry="0.91" fill="#FFFFFF" />
          </g>
          <g transform="translate(16.57, 35.43)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
          <g transform="translate(40.57, 35.43)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
          <g transform="translate(28.57, 37.71)">
            <path
              d="M0 0C2.29 2.29 4.57 2.29 6.86 0"
              fill="none"
              stroke="#0A0A0B"
              strokeWidth="2.06"
              strokeLinecap="round"
            />
          </g>
        </>
      );
    case "slime":
      return (
        <>
          <g transform="translate(9.39, 14.86)">
            <path
              d="M0.9 37.71C-1.39 30.85 0.9 22.85 5.47 17.14C10.04 8 14.61 0 22.61 0C30.61 0 35.18 8 39.75 17.14C44.32 22.85 46.61 30.85 44.32 37.71L0.9 37.71Z"
              fill={color}
            />
          </g>
          <g transform="translate(19.43, 19.43)" opacity="0.55">
            <ellipse cx="3.43" cy="2.29" rx="3.43" ry="2.29" fill="#FFFFFF" />
          </g>
          <g transform="translate(41.14, 51.43)">
            <ellipse cx="2.86" cy="4" rx="2.86" ry="4" fill={color} />
          </g>
          <g transform="translate(23.43, 35.43)">
            <ellipse cx="2.57" cy="3.14" rx="2.57" ry="3.14" fill="#0A0A0B" />
          </g>
          <g transform="translate(35.43, 35.43)">
            <ellipse cx="2.57" cy="3.14" rx="2.57" ry="3.14" fill="#0A0A0B" />
          </g>
          <g transform="translate(24.69, 36.34)">
            <ellipse cx="0.91" cy="0.91" rx="0.91" ry="0.91" fill="#FFFFFF" />
          </g>
          <g transform="translate(36.69, 36.34)">
            <ellipse cx="0.91" cy="0.91" rx="0.91" ry="0.91" fill="#FFFFFF" />
          </g>
          <g transform="translate(16.57, 41.14)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
          <g transform="translate(40.57, 41.14)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
          <g transform="translate(28.57, 43.43)">
            <path
              d="M0 0C2.29 2.29 4.57 2.29 6.86 0"
              fill="none"
              stroke="#0A0A0B"
              strokeWidth="2.06"
              strokeLinecap="round"
            />
          </g>
        </>
      );
    case "tako":
      return (
        <>
          <g transform="translate(12.57, 11.43)">
            <rect width="38.86" height="32" rx="16" ry="16" fill={color} />
          </g>
          <g transform="translate(12.57, 37.71)">
            <rect width="6.29" height="16" rx="3.14" ry="3.14" fill={color} />
          </g>
          <g transform="translate(21.14, 37.71)">
            <rect width="6.29" height="16" rx="3.14" ry="3.14" fill={color} />
          </g>
          <g transform="translate(29.71, 37.71)">
            <rect width="6.29" height="16" rx="3.14" ry="3.14" fill={color} />
          </g>
          <g transform="translate(38.29, 37.71)">
            <rect width="6.29" height="16" rx="3.14" ry="3.14" fill={color} />
          </g>
          <g transform="translate(46.86, 37.71)">
            <rect width="6.29" height="16" rx="3.14" ry="3.14" fill={color} />
          </g>
          <g transform="translate(23.43, 26.29)">
            <ellipse cx="2.57" cy="3.14" rx="2.57" ry="3.14" fill="#0A0A0B" />
          </g>
          <g transform="translate(35.43, 26.29)">
            <ellipse cx="2.57" cy="3.14" rx="2.57" ry="3.14" fill="#0A0A0B" />
          </g>
          <g transform="translate(24.69, 27.2)">
            <ellipse cx="0.91" cy="0.91" rx="0.91" ry="0.91" fill="#FFFFFF" />
          </g>
          <g transform="translate(36.69, 27.2)">
            <ellipse cx="0.91" cy="0.91" rx="0.91" ry="0.91" fill="#FFFFFF" />
          </g>
          <g transform="translate(16.57, 32)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
          <g transform="translate(40.57, 32)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
          <g transform="translate(28.57, 34.29)">
            <path
              d="M0 0C2.29 2.28 4.57 2.28 6.86 0"
              fill="none"
              stroke="#0A0A0B"
              strokeWidth="2.06"
              strokeLinecap="round"
            />
          </g>
        </>
      );
    case "fukuro":
      return (
        <>
          <g transform="translate(13.71, 10.29)">
            <path d="M0 14.85L1.15 0L11.43 8L0 14.85Z" fill={color} />
          </g>
          <g transform="translate(38.86, 10.29)">
            <path d="M11.43 14.85L10.28 0L0 8L11.43 14.85Z" fill={color} />
          </g>
          <g transform="translate(11.43, 14.86)">
            <rect width="41.14" height="40" rx="18.29" ry="18.29" fill={color} />
          </g>
          <g transform="translate(16, 24)">
            <ellipse cx="7.43" cy="7.43" rx="7.43" ry="7.43" fill="#FFFFFF" />
          </g>
          <g transform="translate(33.14, 24)">
            <ellipse cx="7.43" cy="7.43" rx="7.43" ry="7.43" fill="#FFFFFF" />
          </g>
          <g transform="translate(20.57, 28.57)">
            <ellipse cx="3.14" cy="3.43" rx="3.14" ry="3.43" fill="#0A0A0B" />
          </g>
          <g transform="translate(37.71, 28.57)">
            <ellipse cx="3.14" cy="3.43" rx="3.14" ry="3.43" fill="#0A0A0B" />
          </g>
          <g transform="translate(29.14, 40)">
            <path d="M0 0L2.86 4.57L5.72 0L0 0Z" fill="#F5B544" />
          </g>
          <g transform="translate(16, 42.29)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
          <g transform="translate(41.14, 42.29)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
        </>
      );
    case "kumo":
      return (
        <>
          <g transform="translate(10.29, 25.14)">
            <ellipse cx="11.43" cy="11.43" rx="11.43" ry="11.43" fill={color} />
          </g>
          <g transform="translate(20.57, 13.71)">
            <ellipse cx="13.71" cy="13.71" rx="13.71" ry="13.71" fill={color} />
          </g>
          <g transform="translate(34.29, 21.71)">
            <ellipse cx="10.29" cy="10.29" rx="10.29" ry="10.29" fill={color} />
          </g>
          <g transform="translate(10.29, 34.29)">
            <rect width="44.57" height="18.29" rx="9.14" ry="9.14" fill={color} />
          </g>
          <g transform="translate(23.43, 34.29)">
            <ellipse cx="2.57" cy="3.14" rx="2.57" ry="3.14" fill="#0A0A0B" />
          </g>
          <g transform="translate(35.43, 34.29)">
            <ellipse cx="2.57" cy="3.14" rx="2.57" ry="3.14" fill="#0A0A0B" />
          </g>
          <g transform="translate(24.69, 35.2)">
            <ellipse cx="0.91" cy="0.91" rx="0.91" ry="0.91" fill="#FFFFFF" />
          </g>
          <g transform="translate(36.69, 35.2)">
            <ellipse cx="0.91" cy="0.91" rx="0.91" ry="0.91" fill="#FFFFFF" />
          </g>
          <g transform="translate(16.57, 40)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
          <g transform="translate(40.57, 40)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
          <g transform="translate(28.57, 42.29)">
            <path
              d="M0 0C2.29 2.28 4.57 2.28 6.86 0"
              fill="none"
              stroke="#0A0A0B"
              strokeWidth="2.06"
              strokeLinecap="round"
            />
          </g>
        </>
      );
    case "saboten":
      return (
        <>
          <g transform="translate(8, 27.43)">
            <rect width="10.29" height="17.14" rx="5.14" ry="5.14" fill={color} />
          </g>
          <g transform="translate(45.71, 22.86)">
            <rect width="10.29" height="14.86" rx="5.14" ry="5.14" fill={color} />
          </g>
          <g transform="translate(19.43, 9.14)">
            <rect width="25.14" height="45.71" rx="12.57" ry="12.57" fill={color} />
          </g>
          <g transform="translate(26.29, 4.57)">
            <ellipse cx="5.71" cy="4.57" rx="5.71" ry="4.57" fill="#FF8FB1" />
          </g>
          <g transform="translate(23.43, 28.57)">
            <ellipse cx="2.57" cy="3.14" rx="2.57" ry="3.14" fill="#0A0A0B" />
          </g>
          <g transform="translate(35.43, 28.57)">
            <ellipse cx="2.57" cy="3.14" rx="2.57" ry="3.14" fill="#0A0A0B" />
          </g>
          <g transform="translate(24.69, 29.49)">
            <ellipse cx="0.91" cy="0.91" rx="0.91" ry="0.91" fill="#FFFFFF" />
          </g>
          <g transform="translate(36.69, 29.49)">
            <ellipse cx="0.91" cy="0.91" rx="0.91" ry="0.91" fill="#FFFFFF" />
          </g>
          <g transform="translate(16.57, 34.29)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
          <g transform="translate(40.57, 34.29)" opacity="0.7">
            <ellipse cx="3.43" cy="1.94" rx="3.43" ry="1.94" fill="#FF8FB1" />
          </g>
          <g transform="translate(28.57, 36.57)">
            <path
              d="M0 0C2.29 2.29 4.57 2.29 6.86 0"
              fill="none"
              stroke="#0A0A0B"
              strokeWidth="2.06"
              strokeLinecap="round"
            />
          </g>
        </>
      );
  }
}

export function ProviderAvatar({
  name,
  kind = "openai-compat",
  profile,
  previewUrl,
  size = 36,
  className = "",
}: {
  name: string;
  kind?: string;
  profile?: ProviderProfile | null;
  previewUrl?: string | null;
  size?: number;
  className?: string;
}) {
  const [failedUrl, setFailedUrl] = useState<string | null>(null);
  const radius = Math.max(7, Math.round(size * 0.28));
  const rawImg = previewUrl ?? (profile?.avatar === "upload" ? resolveImageUrl(profile.image_url) : null);
  const imgFailed = rawImg !== null && failedUrl === rawImg;

  if (rawImg && !imgFailed) {
    return (
      <span
        aria-hidden
        className={`block shrink-0 overflow-hidden border border-line-2 bg-raise ${className}`}
        style={{ width: size, height: size, borderRadius: radius }}
      >
        <img src={rawImg} alt="" onError={() => setFailedUrl(rawImg)} className="size-full object-cover" />
      </span>
    );
  }

  const template =
    profile?.avatar && profile.avatar !== "letter" && profile.avatar !== "upload"
      ? TEMPLATE_BY_ID.get(profile.avatar)
      : undefined;

  if (template) {
    const tint = profile?.color || template.defaultColor;
    const bg = templateBg(template, profile?.color);
    return (
      <span
        aria-hidden
        className={`block shrink-0 overflow-hidden ${className}`}
        style={{ width: size, height: size, borderRadius: radius, backgroundColor: bg }}
      >
        <svg
          aria-hidden="true"
          data-avatar={template.id}
          viewBox="0 0 64 64"
          width={size}
          height={size}
          className="block size-full"
        >
          <TemplateArtwork id={template.id} color={tint} />
        </svg>
      </span>
    );
  }

  const letterColor = profile?.color || kindColor(kind);
  const letterBg = profile?.color ? mixHex(profile.color, "#1C1C20", 0.14) : undefined;
  return (
    <span
      aria-hidden
      className={`grid shrink-0 place-items-center border border-line-2 bg-raise font-semibold ${className}`}
      style={{
        width: size,
        height: size,
        borderRadius: radius,
        color: letterColor,
        backgroundColor: letterBg,
        fontSize: Math.round(size * 0.38),
      }}
    >
      {initials(name)}
    </span>
  );
}
