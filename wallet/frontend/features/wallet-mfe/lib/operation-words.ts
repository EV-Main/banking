// Operation kinds and states in words, for the wallet element and the activity page. The
// deposit, withdrawal and state keys and English are the operations timeline's
// (`views/operations/lib/format.ts`) on purpose: same word, same translation.

import type { Translate } from "@evinvest/i18n";

/**
 * How a row moves money: `in` and `out` of the wallet, `between` two of its compartments
 * (shown from both ends), or `unknown` for a kind the hub adds later.
 */
export type Direction = "in" | "out" | "between" | "unknown";

/** The activity page's filters. */
export type OperationGroup = "deposits" | "withdrawals" | "transfers" | "charges" | "services";

const KINDS: Readonly<Record<string, { direction: Direction; group: OperationGroup }>> = {
  deposit: { direction: "in", group: "deposits" },
  withdrawal: { direction: "out", group: "withdrawals" },
  move: { direction: "between", group: "transfers" },
  spill: { direction: "between", group: "transfers" },
  spill_return: { direction: "between", group: "transfers" },
  charge: { direction: "out", group: "charges" },
  capture: { direction: "out", group: "charges" },
  book_fill: { direction: "in", group: "services" },
  payout: { direction: "in", group: "services" },
  refund: { direction: "in", group: "services" },
};

export function operationDirection(kind: string): Direction {
  return Object.hasOwn(KINDS, kind) ? KINDS[kind].direction : "unknown";
}

/** Null for a kind this page does not know: it shows under All only. */
export function operationGroup(kind: string): OperationGroup | null {
  return Object.hasOwn(KINDS, kind) ? KINDS[kind].group : null;
}

/** The row's title. `from`, `to` and `scope` are compartment names, already in words. */
export function operationTitle(kind: string, ends: { from: string; to: string; scope: string }, t: Translate): string {
  switch (kind) {
    case "deposit":
      return t("ops.kind.deposit", "Deposit");
    case "withdrawal":
      return t("ops.kind.withdrawal", "Withdrawal");
    case "move":
      return t("ops.kind.move", "Transfer {from} → {to}", ends);
    case "spill":
      return t("ops.kind.spill", "From Main — {scope} ran short", ends);
    case "spill_return":
      return t("ops.kind.spillReturn", "Back to Main from {scope}", ends);
    case "charge":
      return t("ops.kind.charge", "{scope} charge", ends);
    case "capture":
      return t("ops.kind.capture", "{scope} used held funds", ends);
    case "book_fill":
      return t("ops.kind.bookFill", "Order filled in {scope}", ends);
    case "payout":
      return t("ops.kind.payout", "{scope} payout", ends);
    case "refund":
      return t("ops.kind.refund", "{scope} refund", ends);
    default:
      // A kind the hub adds later is still a legible row: its wire id, never translated.
      return kind || t("ops.kind.unknown", "Operation");
  }
}

const SETTLED = new Set(["credited", "completed", "posted"]);

/** Done and nothing left to say about it: the row needs no state badge. */
export function isSettled(state: string): boolean {
  return SETTLED.has(state);
}

export function operationStateLabel(state: string, t: Translate): string {
  switch (state) {
    case "queued":
      return t("ops.state.queued", "Queued");
    case "processing":
      return t("ops.state.processing", "Processing");
    case "pending":
      return t("ops.state.pending", "Pending");
    case "failed":
      return t("ops.state.failed", "Failed");
    case "cancelled":
      return t("ops.state.cancelled", "Cancelled");
    default:
      return state.replace(/_/g, " ");
  }
}
