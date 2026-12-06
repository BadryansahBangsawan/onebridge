/** Segmented readiness bar used on Overview and Providers cards. */
export function SegmentBar({
  ready,
  total,
  color,
  maxSlots = 12,
  height = 6,
}: {
  ready: number;
  total: number;
  color: string;
  maxSlots?: number;
  height?: number;
}) {
  const count = total > 0 ? Math.min(maxSlots, total) : 6;
  const filled = total > 0 ? Math.round((ready / total) * count) : 0;
  const slots = Array.from({ length: count }, (_, n) => n + 1);

  return (
    <div className="flex gap-[3px]" aria-hidden>
      {slots.map((slot) => (
        <span
          key={slot}
          className="flex-1 rounded-[3px]"
          style={{
            height,
            background: slot <= filled ? color : "#2a2a2f",
          }}
        />
      ))}
    </div>
  );
}
