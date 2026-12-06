/** Segmented readiness bar used on Overview and Providers cards. */
export function SegmentBar({
  ready,
  total,
  color,
  maxSlots = 12,
}: {
  ready: number;
  total: number;
  color: string;
  maxSlots?: number;
}) {
  const count = Math.min(maxSlots, Math.max(1, total));
  const filled = total > 0 ? Math.round((ready / total) * count) : 0;
  const slots = Array.from({ length: count }, (_, n) => n + 1);

  return (
    <div className="flex gap-1" aria-hidden>
      {slots.map((slot) => (
        <span
          key={slot}
          className="h-1.5 flex-1 rounded-full"
          style={{
            background: slot <= filled ? color : "var(--color-line-2)",
          }}
        />
      ))}
    </div>
  );
}
