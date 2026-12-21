"use client";

import { ArrowUpRight, X } from "lucide-react";
import { useState } from "react";

import { Button, ListRows, Skeleton, Spinner } from "@evinvest/uikit";

import { compartmentsResource } from "@/entities/compartment/model/compartment-resource";
import { cancelWithdrawal, operationsResource, withdrawalsResource } from "@/entities/wallet/model/wallet-resource";
import { OperationRow, operationGroup, parseCompartments, parseWalletHistory, type OperationGroup } from "@/features/wallet-mfe";
import { errorMessage } from "@/shared/lib/api-client";
import { cn } from "@/shared/lib/cn";
import { formatMoment } from "@/shared/lib/datetime";
import { useResource } from "@/shared/lib/resource";
import { useTimeZone } from "@/shared/lib/time-zone";
import { Link } from "@/shared/ui/zone-link";
import { StaggerItem } from "@/shared/ui/motion";
import { dayLabel, timeLabel } from "@/views/operations/lib/format";
import { useFirstDepositSignal } from "@/views/wallet/model/use-first-deposit-signal";
import { WALLET_CARD, WalletScreen } from "@/views/wallet/ui/wallet-chrome";
import { useLocale, useT } from "@evinvest/i18n/react";

// The hub's largest page; the rest of the timeline is not reachable from here.
const READ = 200;
const PAGE = 50;

type Filter = "all" | OperationGroup;

const releasesLater = (at: unknown) => Number(at) * 1000 > Date.now();

export function ActivityView() {
  const t = useT();
  useFirstDepositSignal();
  const locale = useLocale();
  const timeZone = useTimeZone();
  const [filter, setFilter] = useState<Filter>("all");
  const [shown, setShown] = useState(PAGE);
  const [cancelError, setCancelError] = useState<unknown>(null);
  const [busy, setBusy] = useState<string | null>(null);

  const operations = useResource(operationsResource, READ);
  const compartments = useResource(compartmentsResource);
  // The feed has no release time; a queued withdrawal's comes from the withdrawals read.
  const withdrawals = useResource(withdrawalsResource);
  const releaseAt = new Map((withdrawals.data?.withdrawals ?? []).map((w) => [w.id ?? "", w.release_at]));
  const held = (id: string) => {
    const at = releaseAt.get(id);
    return releasesLater(at) ? t("wallet.heldUntil", "held until {time}", { time: formatMoment(String(at), locale) }) : null;
  };

  const cancel = async (id: string) => {
    setBusy(id);
    try {
      // Cancelling names the wallet, withdrawals and operations tags, so this list
      // refreshes itself — and so does the balance on any other open surface.
      await cancelWithdrawal(id);
    } catch (e) {
      setCancelError(e);
    } finally {
      setBusy(null);
    }
  };

  const filters: { value: Filter; label: string }[] = [
    { value: "all", label: t("wallet.filterAll", "All") },
    { value: "deposits", label: t("wallet.filterDeposits", "Deposits") },
    { value: "withdrawals", label: t("wallet.filterWithdrawals", "Withdrawals") },
    { value: "transfers", label: t("wallet.filterTransfers", "Transfers") },
    { value: "charges", label: t("wallet.filterCharges", "Service charges") },
    { value: "services", label: t("wallet.filterServices", "From services") },
  ];

  const loading = operations.isLoading || compartments.isLoading;
  // A failed refresh keeps the list it last showed; only a read that never succeeded is
  // worth reporting in its place.
  const failure = cancelError ?? (operations.data ? null : operations.error) ?? (compartments.data ? null : compartments.error) ?? null;
  const all = operations.data ? parseWalletHistory(operations.data).operations : [];
  const names = compartments.data ? parseCompartments(compartments.data) : [];
  const matching = all.filter((o) => filter === "all" || operationGroup(o.kind) === filter);
  const days: { day: string; rows: typeof matching }[] = [];
  for (const operation of matching.slice(0, shown)) {
    const day = dayLabel(operation.createdAt, t, locale, new Date(), timeZone);
    const last = days.at(-1);
    if (last?.day === day) last.rows.push(operation);
    else days.push({ day, rows: [operation] });
  }

  return (
    <WalletScreen title={t("ui.walletHistory", "History")} subtitle={t("wallet.activitySubAll", "Deposits, withdrawals, transfers and service charges")} back="/wallet">
      {failure !== null && (
        <StaggerItem as="p" className="text-sm text-accent-error">
          {errorMessage(failure, t)}
        </StaggerItem>
      )}

      <StaggerItem className="flex flex-col gap-4 lg:max-w-190">
        <div role="group" aria-label={t("wallet.filter", "Show")} className="flex flex-wrap gap-2">
          {filters.map((f) => (
            <Button key={f.value} type="button" size="sm" variant={filter === f.value ? "primary" : "outline"} aria-pressed={filter === f.value} className="rounded-full" onClick={() => setFilter(f.value)}>
              {f.label}
            </Button>
          ))}
        </div>
        {loading ? (
          <Skeleton className="h-64 w-full rounded-xl" />
        ) : all.length === 0 ? (
          <EmptyState />
        ) : (
          <div className={cn(WALLET_CARD, "flex flex-col gap-4 p-4 lg:p-5")}>
            {days.length === 0 && <p className="text-sm text-ink-soft">{t("wallet.filterEmpty", "Nothing of this kind yet.")}</p>}
            {days.map(({ day, rows }) => (
              <section key={day} className="flex flex-col gap-1">
                <h2 className="text-xs font-medium text-ink-soft">{day}</h2>
                <ListRows>
                  {rows.map((operation) => (
                    <OperationRow
                      key={operation.id}
                      operation={operation}
                      compartments={names}
                      when={[timeLabel(operation.createdAt, locale, timeZone), operation.kind === "withdrawal" && operation.state === "queued" ? held(operation.id) : null].filter(Boolean).join(" · ")}
                      action={
                        operation.kind === "withdrawal" && operation.state === "queued" ? (
                          <button
                            type="button"
                            disabled={busy === operation.id}
                            onClick={() => void cancel(operation.id)}
                            aria-label={t("wallet.cancelWithdrawal", "Cancel withdrawal")}
                            className="rounded-md border border-border p-1 text-ink-soft outline-none transition-colors hover:text-ink focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50"
                          >
                            {busy === operation.id ? <Spinner className="size-3" aria-hidden /> : <X className="size-3" />}
                          </button>
                        ) : undefined
                      }
                    />
                  ))}
                </ListRows>
              </section>
            ))}
            {matching.length > shown && (
              <Button type="button" variant="outline" className="self-center" onClick={() => setShown((n) => n + PAGE)}>
                {t("wallet.loadMore", "Load more")}
              </Button>
            )}
          </div>
        )}
      </StaggerItem>
    </WalletScreen>
  );
}

function EmptyState() {
  const t = useT();
  return (
    <div className={cn(WALLET_CARD, "flex flex-col items-center gap-3 px-6 py-12 text-center lg:max-w-100")}>
      <span className="flex size-11 items-center justify-center rounded-xl bg-primary-ink/15">
        <ArrowUpRight className="size-5 text-primary-ink" />
      </span>
      <p className="text-sm font-semibold text-ink">{t("wallet.noActivity", "No activity yet")}</p>
      <p className="max-w-65 text-xs text-ink-soft">{t("wallet.noActivityHint", "Your deposits and withdrawals will appear here once you make your first transfer.")}</p>
      <Button asChild className="mt-1">
        <Link href="/wallet/deposit">{t("wallet.newDeposit", "New deposit")}</Link>
      </Button>
    </div>
  );
}
