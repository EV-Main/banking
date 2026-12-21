import { useLocale, useT } from "@evinvest/i18n/react";

import { ArrowDown, ArrowLeftRight, ArrowUp, CornerDownLeft, HandCoins, Handshake, Minus, Undo2, Zap, type LucideIcon } from "lucide-react";
import type { ReactNode } from "react";

import { Badge, Empty, EmptyDescription, EmptyHeader, EmptyTitle, ListRows } from "@evinvest/uikit";

import { MAIN } from "@/entities/compartment/lib/move";
import { inUnits } from "@/entities/compartment/lib/units";
import { cn } from "@/shared/lib/cn";
import { intlLocale } from "@/shared/lib/intl-locale";
import { formatUsd } from "@/shared/lib/money";
import { networkLabel } from "@/shared/lib/rail";

import { isSettled, operationDirection, operationStateLabel, operationTitle } from "../lib/operation-words";
import type { WalletCompartment, WalletHistory, WalletOperation } from "../lib/parse";

// Light DOM: a host without a CSS reset would indent the list and push values past the card.
const UNPADDED = "m-0 list-none p-0";
// The newest few; the rest is the activity page's.
const RECENT = 5;

const ICONS: Readonly<Record<string, { icon: LucideIcon; tone: string }>> = {
  deposit: { icon: ArrowDown, tone: "text-positive" },
  withdrawal: { icon: ArrowUp, tone: "text-ink-soft" },
  move: { icon: ArrowLeftRight, tone: "text-ink-soft" },
  spill: { icon: Zap, tone: "text-accent-warn" },
  spill_return: { icon: CornerDownLeft, tone: "text-ink-soft" },
  charge: { icon: Minus, tone: "text-ink-soft" },
  capture: { icon: Minus, tone: "text-ink-soft" },
  book_fill: { icon: Handshake, tone: "text-positive" },
  payout: { icon: HandCoins, tone: "text-positive" },
  refund: { icon: Undo2, tone: "text-positive" },
};

/** One row of the timeline. `when` is the caller's: a full stamp in a list, a time under a day heading. */
export function OperationRow({ operation, compartments, when, action }: { operation: WalletOperation; compartments: readonly WalletCompartment[]; when: string; action?: ReactNode }) {
  const t = useT();
  const locale = useLocale();
  // A compartment the list no longer carries (a closed scope) is named by its id.
  const name = (scope: string) => (scope === MAIN ? t("walletMfe.mainName", "Main") : (compartments.find((c) => c.scope === scope)?.name ?? scope));
  const direction = operationDirection(operation.kind);
  const { icon: Icon, tone } = Object.hasOwn(ICONS, operation.kind) ? ICONS[operation.kind] : { icon: ArrowLeftRight, tone: "text-ink-soft" };
  const ends = { from: name(operation.fromScope), to: name(operation.toScope), scope: name(operation.scope) };
  const title = operationTitle(operation.kind, ends, t) + (operation.network ? ` · ${networkLabel(operation.network)}` : "");
  const usd = operation.amount === "" ? "—" : formatUsd(operation.amount, locale);
  // A compartment the list does not carry has no unit to show.
  const unit = compartments.find((c) => c.scope === operation.scope)?.unit ?? null;
  // The Unicode minus mirrors the plus; a hyphen is narrower and breaks the column.
  const amount =
    operation.amount === "" || direction === "unknown" ? (
      <span className="text-ink">{usd}</span>
    ) : direction === "between" ? (
      <>
        <span className="text-ink">{`−${usd} ${ends.from}`}</span>
        <span className="text-xs text-positive">{`+${usd} ${ends.to}`}</span>
      </>
    ) : (
      <>
        <span className={direction === "in" ? "text-positive" : "text-ink"}>{`${direction === "in" ? "+" : "−"}${usd}`}</span>
        {unit && <span className="text-xs font-normal text-ink-soft">{inUnits(operation.amount, unit, locale)}</span>}
      </>
    );
  return (
    <li className="flex min-w-0 items-center gap-3 py-3">
      <span className={cn("flex size-8 shrink-0 items-center justify-center rounded-full bg-muted", tone)}>
        <Icon className="size-4" aria-hidden />
      </span>
      <span className="flex min-w-0 flex-1 flex-col gap-0.5">
        <span className="flex min-w-0 flex-wrap items-center gap-2">
          <span className="text-sm font-medium text-ink">{title}</span>
          {isSettled(operation.state) ? null : <Badge variant="outline">{operationStateLabel(operation.state, t)}</Badge>}
        </span>
        <span className="text-xs text-ink-soft">{[operation.memo, when].filter(Boolean).join(" · ")}</span>
      </span>
      <span className="flex shrink-0 flex-col items-end text-sm font-medium tabular-nums">{amount}</span>
      {action}
    </li>
  );
}

/** A scope host keeps main's rows and its own compartment's; the full wallet keeps every row. */
export function HistoryList({ history, compartments, scope }: { history: WalletHistory; compartments: readonly WalletCompartment[]; scope: string | null }) {
  const t = useT();
  const locale = useLocale();
  const rows = history.operations.filter((o) => scope === null || o.scope === MAIN || o.scope === scope).slice(0, RECENT);
  if (rows.length === 0) {
    return (
      <Empty>
        <EmptyHeader>
          <EmptyTitle>{t("walletMfe.historyEmpty", "No activity yet")}</EmptyTitle>
          <EmptyDescription>{t("walletMfe.historyEmptyDesc", "Deposits, withdrawals and transfers will show up here.")}</EmptyDescription>
        </EmptyHeader>
      </Empty>
    );
  }
  const stamp = new Intl.DateTimeFormat(intlLocale(locale), { dateStyle: "medium", timeStyle: "short" });
  return (
    <ListRows className={UNPADDED}>
      {rows.map((operation) => (
        <OperationRow key={operation.id} operation={operation} compartments={compartments} when={operation.createdAt > 0 ? stamp.format(new Date(operation.createdAt * 1000)) : ""} />
      ))}
    </ListRows>
  );
}
