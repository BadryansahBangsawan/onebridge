import { CheckCircle2, XCircle } from "lucide-react";
import type { TestResult } from "../lib/api";
import { formatMs } from "../lib/entities";

/** Result of Test on a provider or a model: latency, which model/account, sample or the error. */
export function TestPanel({ result }: { result: TestResult | null }) {
  if (!result) return null;
  return (
    <div
      role="status"
      className={`rounded-xl border px-3 py-2.5 text-[12px] leading-relaxed ${
        result.ok ? "border-ok/25 bg-ok/[0.06]" : "border-bad/30 bg-bad/[0.07]"
      }`}
    >
      <div className="flex items-center gap-1.5 font-semibold">
        {result.ok ? (
          <CheckCircle2 size={14} className="text-ok" />
        ) : (
          <XCircle size={14} className="text-bad" />
        )}
        <span className={result.ok ? "text-ok" : "text-bad"}>
          {result.ok ? `Answered in ${formatMs(result.latency_ms)}` : (result.error?.code ?? "Test failed")}
        </span>
      </div>
      <p className="mt-1 text-fg-2">
        <span className="num">{result.model}</span>
        {result.ttft_ms !== undefined && <> · first token {formatMs(result.ttft_ms)}</>}
        {result.account_id && <> · account {result.account_id}</>}
      </p>
      {result.ok && result.sample && <p className="mt-1 line-clamp-3 text-fg-3">{result.sample}</p>}
      {!result.ok && result.error && <p className="mt-1 text-fg-2">{result.error.message}</p>}
    </div>
  );
}
