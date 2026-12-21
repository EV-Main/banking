import { useT } from "@evinvest/i18n/react";

import { GatedButton } from "./gated-button";

/**
 * The pay button a scope host puts next to an invoice. It knows the invoice's id and nothing
 * else: the amount and the payee are read on evinvest.ltd from the invoice banking issued,
 * so nothing the host renders can change what gets paid. Without a usable id the host SDK
 * would refuse the action anyway.
 */
export function PayInvoiceButton({ invoice, onPay }: { invoice: string | null; onPay: () => void }) {
  const t = useT();
  return (
    <GatedButton target={invoice} reason={t("walletMfe.noInvoice", "There is no invoice to pay here.")} onClick={onPay}>{t("walletMfe.payInvoice", "Pay invoice")}</GatedButton>
  );
}
