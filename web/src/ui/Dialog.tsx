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
  footerLeft,
  width = 600,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  subtitle?: ReactNode;
  children: ReactNode;
  footer?: ReactNode;
  footerLeft?: ReactNode;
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
      className="panel m-auto w-full rounded-[26px] border-[#2a2a2f] p-0 text-fg shadow-[0_24px_64px_rgba(0,0,0,0.68)] open:animate-[pop_180ms_var(--ease-out-expo)]"
    >
      <div className="flex items-start justify-between gap-4 px-[26px] pt-6 pb-[18px]">
        <div className="min-w-0">
          <h2
            ref={titleRef}
            id={titleId}
            tabIndex={-1}
            className="text-[20px] font-semibold tracking-[-0.015em] outline-none"
          >
            {title}
          </h2>
          {subtitle && <p className="mt-1 text-[13px] text-fg-3">{subtitle}</p>}
        </div>
        <button
          type="button"
          onClick={onClose}
          aria-label="Close"
          className="grid size-[34px] shrink-0 place-items-center rounded-[11px] bg-panel-2 text-fg-3 transition-colors hover:bg-raise hover:text-fg"
        >
          <X size={16} />
        </button>
      </div>
      <div className="max-h-[calc(100dvh-176px)] overflow-y-auto px-[26px] pt-0.5 pb-5">{children}</div>
      {footer && (
        <div
          className={`flex flex-wrap items-center gap-2.5 border-t border-line-2 px-[26px] py-[18px] ${
            footerLeft ? "justify-between" : "justify-end"
          }`}
        >
          {footerLeft && <div className="flex items-center gap-2">{footerLeft}</div>}
          <div className="flex flex-wrap items-center justify-end gap-2.5">{footer}</div>
        </div>
      )}
    </dialog>
  );
}
