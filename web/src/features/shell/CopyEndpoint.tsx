import { Check, Copy } from "lucide-react";
import { Button } from "../../ui/Button";
import { useCopy } from "./clipboard";
import { useShell } from "./ShellContext";

export function CopyEndpoint() {
  const { caps } = useShell();
  const { state, copy } = useCopy();
  const Icon = state === "copied" ? Check : Copy;
  const label = state === "copied" ? "Copied" : state === "failed" ? "Copy failed" : "Copy endpoint";
  return (
    <>
      <span className="hidden sm:block">
        <Button variant="primary" onClick={() => copy(caps.api_base)} title={caps.api_base}>
          <Icon size={15} />
          <span aria-live="polite">{label}</span>
        </Button>
      </span>
      <span className="sm:hidden">
        <Button variant="primary" size="icon" onClick={() => copy(caps.api_base)} aria-label={label}>
          <Icon size={17} />
        </Button>
      </span>
    </>
  );
}
