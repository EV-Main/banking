import { useLocale, useT } from "@evinvest/i18n/react";

import { useId, type ReactNode } from "react";

import { Button, Card, CardContent, CardHeader, CardTitle, ResourceError, Skeleton } from "@evinvest/uikit";

import { MAIN } from "@/entities/compartment/lib/move";
import { inUnits } from "@/entities/compartment/lib/units";
import { zonePagePath } from "@/shared/config/base-path";
import { formatUsd, fromBaseUnits, toBaseUnits } from "@/shared/lib/money";

import type { WalletBalance, WalletCompartment } from "../lib/parse";
import type { WalletAction } from "../lib/wallet-action";
import { useWalletData } from "../model/use-wallet-data";
import { BalanceRows } from "./balance-rows";
import { HistoryList } from "./history-list";
import { SignedOutCard } from "./signed-out-card";
import { WalletActions } from "./wallet-actions";

export interface WalletPanelProps {
  /** The wallet origin — where the bundle came from, and where its BFF and action pages are. */
  origin: string;
  /** A scope host's id, or null for the full wallet. */
  scope: string | null;
  onAction: (action: WalletAction) => void;
  /** Moves when an action that ran in this page went through: the figures are read again. */
  revision: number;
}

function Wallets({ balance, compartments, scope, actions }: { balance: WalletBalance; compartments: WalletCompartment[]; scope: string | null; actions: ReactNode }) {
  const t = useT();
  const locale = useLocale();
  // A scope host shows main and its own compartment; the full wallet every compartment.
  const shown = compartments.filter((c) => c.scope !== MAIN && (scope === null || c.scope === scope));
  const unit = scope === null ? null : (shown[0]?.unit ?? null);
  const total = fromBaseUnits([balance.available, balance.pendingWithdrawal, ...shown.map((c) => c.total)].reduce((sum, usd) => sum + toBaseUnits(usd), 0n));
  return (
    <>
      {/* Both directions are variants: a host's own `flex-col` would outrank `@md:flex-row` from the element's lower layer. */}
      <div className="flex gap-4 @max-md:flex-col @md:items-end @md:justify-between">
        <div className="flex flex-col">
          <span className="text-xs text-ink-soft">{t("walletMfe.total", "Total")}</span>
          <span className="text-3xl font-semibold tabular-nums text-ink">{formatUsd(total, locale)}</span>
          {unit && <span className="text-xs tabular-nums text-ink-soft">{inUnits(total, unit, locale)}</span>}
        </div>
        {actions}
      </div>
      <BalanceRows balance={balance} compartments={shown} unit={unit} />
    </>
  );
}

/** Balances and history, read from the wallet origin; the money actions leave the element. */
export function WalletPanel({ origin, scope, onAction, revision }: WalletPanelProps) {
  const t = useT();
  const locale = useLocale();
  const historyId = useId();
  const { data, reload } = useWalletData(origin, revision);

  if (data.status === "signed_out") return <SignedOutCard origin={origin} />;

  const ready = data.status === "ready" ? data : null;
  const actions = <WalletActions origin={origin} scope={scope} onAction={onAction} />;
  return (
    <Card aria-busy={data.status === "loading"} className="@container">
      <CardHeader>
        <CardTitle>{t("ui.wallet", "Wallet")}</CardTitle>
      </CardHeader>
      <CardContent className="flex flex-col gap-6">
        {data.status === "error" && <ResourceError message={t("walletMfe.unavailable", "Your wallet could not be loaded.")} onRetry={reload} />}
        {/* Stale figures are flagged above them; a read that never arrived is reported in
            its own place below. */}
        {ready?.refreshFailed && ready.balance && ready.compartments && ready.history && (
          <ResourceError message={t("walletMfe.stale", "Some figures may be out of date.")} onRetry={reload} />
        )}
        {data.status === "loading" && <Skeleton className="h-40 w-full" />}
        {ready && !(ready.balance && ready.compartments) && <ResourceError message={t("walletMfe.balanceUnavailable", "Your balance could not be loaded.")} onRetry={reload} />}
        {ready?.balance && ready.compartments ? <Wallets balance={ready.balance} compartments={ready.compartments} scope={scope} actions={actions} /> : actions}
        {ready && (
          <section className="flex flex-col gap-2" aria-labelledby={historyId}>
            <div className="flex items-center justify-between gap-2">
              <h3 id={historyId} className="m-0 text-sm font-medium text-ink-soft">
                {t("walletMfe.history", "Recent activity")}
              </h3>
              <Button asChild variant="link" size="sm" className="px-0">
                <a href={new URL(zonePagePath(locale, "/wallet/activity"), origin).href}>{t("walletMfe.allActivity", "View all")}</a>
              </Button>
            </div>
            {ready.history && ready.compartments ? (
              <HistoryList history={ready.history} compartments={ready.compartments} scope={scope} />
            ) : (
              <ResourceError message={t("walletMfe.historyUnavailable", "Your activity could not be loaded.")} onRetry={reload} />
            )}
          </section>
        )}
      </CardContent>
    </Card>
  );
}
