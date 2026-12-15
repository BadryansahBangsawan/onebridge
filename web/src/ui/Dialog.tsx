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
  headerExtra,
  subtitle,
  children,
  footer,
  footerLeft,
  width = 620,
  sheetOnMobile = false,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  headerExtra?: ReactNode;
  subtitle?: ReactNode;
  children: ReactNode;
  footer?: ReactNode;
  footerLeft?: ReactNode;
  width?: number;
  sheetOnMobile?: boolean;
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
      style={{ maxWidth: `min(${width}px, calc(100vw - ${sheetOnMobile ? "0px" : "24px"}))` }}
      className={`panel m-auto max-h-[calc(100dvh-24px)] w-full overflow-hidden border-[#2a2a2f] p-0 text-fg shadow-[0_24px_64px_rgba(0,0,0,0.68)] open:flex open:flex-col open:animate-[pop_180ms_var(--ease-out-expo)] ${
        sheetOnMobile
          ? "max-sm:mb-0 max-sm:mt-auto max-sm:max-h-[92dvh] max-sm:rounded-t-[26px] max-sm:rounded-b-none sm:max-w-[calc(100vw-24px)] sm:rounded-[26px]"
          : "rounded-[26px]"
      }`}
    >
      <div className="flex shrink-0 items-start justify-between gap-4 border-b border-line/80 px-[26px] pt-5 pb-4">
        <div className="min-w-0">
          <div className="flex flex-wrap items-center gap-2.5">
            <h2
              ref={titleRef}
              id={titleId}
              tabIndex={-1}
              className="text-[20px] font-semibold tracking-[-0.015em] outline-none"
            >
              {title}
            </h2>
            {headerExtra}
          </div>
          {subtitle && <p className="mt-1 text-[13px] text-fg-3">{subtitle}</p>}
        </div>
        <button
          type="button"
          onClick={onClose}
          aria-label="Close"
          className="grid size-[34px] shrink-0 place-items-center rounded-[11px] border border-line-2 bg-panel-2 text-fg-3 transition-colors hover:bg-raise hover:text-fg"
        >
          <X size={16} />
        </button>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto px-[26px] py-5">{children}</div>
      {footer && (
        <div
          className={`flex shrink-0 flex-wrap items-center gap-2.5 border-t border-line-2 px-[26px] py-[18px] ${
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
