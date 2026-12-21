import { useLocale, useT } from "@evinvest/i18n/react";

import { ListRow, ListRows } from "@evinvest/uikit";

import { inUnits, type ScopeUnit } from "@/entities/compartment/lib/units";
import { formatUsd, fromBaseUnits, toBaseUnits } from "@/shared/lib/money";

import type { WalletBalance, WalletCompartment } from "../lib/parse";

// Light DOM: a host without a CSS reset would indent the list and push values past the card.
const UNPADDED = "m-0 list-none p-0";

function Figure({ usd, unit }: { usd: string; unit: ScopeUnit | null }) {
  const locale = useLocale();
  return (
    <span className="flex flex-col items-end">
      <span className="text-sm font-medium text-ink">{formatUsd(usd, locale)}</span>
      {unit && <span className="text-xs text-ink-soft">{inUnits(usd, unit, locale)}</span>}
    </span>
  );
}

/**
 * The wallets: main and the compartments shown, together the total above them. A pending
 * withdrawal is main's frozen part, as a compartment's hold is its own. Main is shown in the
 * host's units, since that is what a transfer into the host's compartment turns it into.
 */
export function BalanceRows({ balance, compartments, unit }: { balance: WalletBalance; compartments: readonly WalletCompartment[]; unit: ScopeUnit | null }) {
  const t = useT();
  const locale = useLocale();
  return (
    <ListRows className={UNPADDED}>
      <ListRow
        label={t("walletMfe.mainName", "Main")}
        description={
          toBaseUnits(balance.pendingWithdrawal) > 0n
            ? t("walletMfe.inWithdrawal", "{amount} in withdrawal", { amount: formatUsd(balance.pendingWithdrawal, locale) })
            : t("walletMfe.mainDesc", "Deposits and withdrawals go through here")
        }
        value={<Figure usd={fromBaseUnits(toBaseUnits(balance.available) + toBaseUnits(balance.pendingWithdrawal))} unit={unit} />}
      />
      {compartments.map((c) => (
        <ListRow
          key={c.scope}
          label={c.name}
          description={toBaseUnits(c.held) > 0n ? t("walletMfe.held", "{amount} on hold by the service", { amount: formatUsd(c.held, locale) }) : undefined}
          value={<Figure usd={c.total} unit={c.unit} />}
        />
      ))}
    </ListRows>
  );
}
