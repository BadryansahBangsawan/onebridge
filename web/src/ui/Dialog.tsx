import { X } from "lucide-react";
import { type ReactNode, useEffect, useId, useRef } from "react";

/**
 * Native <dialog> opened with showModal(): focus trap, Escape and inert background come from the browser.
 * Escape and the close button call onClose; the parent owns `open`.
 */
export function Dialog({
  open,
  onClose,
  title,
  subtitle,
  children,
  footer,
  width = 520,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  subtitle?: ReactNode;
  children: ReactNode;
  footer?: ReactNode;
  width?: number;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const titleRef = useRef<HTMLHeadingElement>(null);
  const titleId = useId();

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    if (open && !el.open) {
      el.showModal();
      titleRef.current?.focus({ preventScroll: true });
    }
    if (!open && el.open) el.close();
  }, [open]);

  return (
    // biome-ignore lint/a11y/useKeyWithClickEvents: backdrop click is a mouse shortcut; keyboard users close with Escape (onCancel)
    <dialog
      ref={ref}
      aria-labelledby={titleId}
      onCancel={(e) => {
        e.preventDefault();
        onClose();
      }}
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
      style={{ maxWidth: `min(${width}px, calc(100vw - 24px))` }}
      className="panel m-auto w-full rounded-[24px] border-line-3 p-0 text-fg shadow-2xl open:animate-[pop_180ms_var(--ease-out-expo)]"
    >
      <div className="flex items-start justify-between gap-4 border-b border-line px-6 py-4.5">
        <div className="min-w-0">
          <h2
            ref={titleRef}
            id={titleId}
            tabIndex={-1}
            className="text-[17px] font-semibold tracking-[-0.01em] outline-none"
          >
            {title}
          </h2>
          {subtitle && <p className="mt-0.5 text-[12.5px] text-fg-3">{subtitle}</p>}
        </div>
        <button
          type="button"
          onClick={onClose}
          aria-label="Close"
          className="grid size-8 shrink-0 place-items-center rounded-[10px] border border-line bg-panel-2 text-fg-3 transition-colors hover:border-line-2 hover:text-fg"
        >
          <X size={15} />
        </button>
      </div>
      <div className="max-h-[calc(100dvh-168px)] overflow-y-auto px-6 py-5">{children}</div>
      {footer && (
        <div className="flex flex-wrap items-center justify-end gap-2 border-t border-line px-6 py-4">
          {footer}
        </div>
      )}
    </dialog>
  );
}
