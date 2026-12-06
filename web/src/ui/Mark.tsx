export function Mark({ size = 30 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 30 30" aria-hidden="true" className="shrink-0">
      <rect width="30" height="30" rx="10" fill="#D4FF3A" />
      <path
        transform="translate(5 5)"
        d="M4 10C4 6.5 6.5 4 10 4M16 10C16 13.5 13.5 16 10 16"
        fill="none"
        stroke="#0A0A0B"
        strokeWidth="2.4"
        strokeLinecap="round"
      />
    </svg>
  );
}
