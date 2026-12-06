import { RotateCw } from "lucide-react";
import type { ReactNode } from "react";
import { ApiError } from "../lib/api";
import { Button } from "./Button";

export function Skeleton({ className = "" }: { className?: string }) {
  return (
    <div
      aria-hidden
      className={`rounded-xl bg-[linear-gradient(90deg,var(--color-panel-2)_0%,var(--color-raise)_50%,var(--color-panel-2)_100%)] bg-[length:200%_100%] animate-[shimmer_1.4s_linear_infinite] ${className}`}
    />
  );
}

export function Empty({
  icon,
  title,
  children,
  action,
}: {
  icon: ReactNode;
  title: string;
  children?: ReactNode;
  action?: ReactNode;
}) {
  return (
    <div className="flex flex-col items-center px-6 py-14 text-center">
      <div className="mb-4 grid size-12 place-items-center rounded-2xl border border-line-2 bg-panel-2 text-fg-2">
        {icon}
      </div>
      <p className="text-[15px] font-semibold">{title}</p>
      {children && (
        <div className="mt-1.5 max-w-[46ch] text-[13px] leading-relaxed text-fg-2">{children}</div>
      )}
      {action && <div className="mt-5">{action}</div>}
    </div>
  );
}

export function errorText(err: unknown): string {
  if (err instanceof ApiError) return err.message;
  if (err instanceof Error) return err.message;
  return "Something went wrong.";
}

export function ErrorState({
  error,
  onRetry,
  retrying,
}: {
  error: unknown;
  onRetry: () => void;
  retrying?: boolean;
}) {
  return (
    <div role="alert" className="flex flex-col items-center px-6 py-14 text-center">
      <p className="text-[15px] font-semibold">Couldn't load this</p>
      <p className="mt-1.5 max-w-[46ch] text-[13px] leading-relaxed text-fg-2">{errorText(error)}</p>
      <Button className="mt-5" onClick={onRetry} disabled={retrying} busy={retrying}>
        <RotateCw size={14} className={retrying ? "animate-spin" : ""} />
        Retry
      </Button>
    </div>
  );
}
