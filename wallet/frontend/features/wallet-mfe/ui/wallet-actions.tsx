import { useLocale, useT } from "@evinvest/i18n/react";

import { ArrowDown, ArrowLeftRight, ArrowUp } from "lucide-react";

import { Button } from "@evinvest/uikit";

import { zonePagePath } from "@/shared/config/base-path";

import type { WalletAction } from "../lib/wallet-action";

const BUTTON = "flex-1 @md:flex-none";

/**
 * The money actions. Each is a button, not a link: what happens is the host's to decide
 * (`ev:wallet-action` → a popup on evinvest.ltd) and only a click left alone navigates.
 * Deposit is not an action in that contract — it moves nothing, it shows an address — so it
 * is a plain link, and only in the full wallet: on a scope host money enters through main.
 */
export function WalletActions({ origin, scope, onAction }: { origin: string; scope: string | null; onAction: (action: WalletAction) => void }) {
  const t = useT();
  const locale = useLocale();
  return (
    <div className="flex gap-2">
      {scope === null && (
        <Button size="sm" className={BUTTON} href={new URL(zonePagePath(locale, "/wallet/deposit"), origin).href}>
          <ArrowDown aria-hidden />
          {t("ui.deposit", "Deposit")}
        </Button>
      )}
      <Button type="button" size="sm" className={BUTTON} variant={scope === null ? "outline" : "primary"} onClick={() => onAction("move")}>
        <ArrowLeftRight aria-hidden />
        {t("walletMfe.transfer", "Transfer")}
      </Button>
      <Button type="button" size="sm" className={BUTTON} variant="outline" onClick={() => onAction("withdraw")}>
        <ArrowUp aria-hidden />
        {t("ui.withdraw", "Withdraw")}
      </Button>
    </div>
  );
}
