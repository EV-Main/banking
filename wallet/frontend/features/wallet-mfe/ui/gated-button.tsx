import { type ReactNode, useId } from "react";

import { Button } from "@evinvest/uikit";

/** Disabled, with the reason beside it, while there is no id to act on. */
export function GatedButton({ target, reason, onClick, children }: { target: string | null; reason: ReactNode; onClick: () => void; children: ReactNode }) {
  const reasonId = useId();
  const disabled = target === null;
  return (
    <span className="inline-flex flex-col gap-1">
      <Button type="button" disabled={disabled} aria-describedby={disabled ? reasonId : undefined} onClick={onClick}>
        {children}
      </Button>
      {disabled && (
        <span id={reasonId} className="text-xs text-ink-soft">
          {reason}
        </span>
      )}
    </span>
  );
}
