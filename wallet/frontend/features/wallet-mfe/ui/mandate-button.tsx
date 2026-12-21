import { useT } from "@evinvest/i18n/react";

import { GatedButton } from "./gated-button";

/**
 * The button a service puts where it asks for a mandate. It knows the stored request's id and
 * nothing else: the caps, the service and the expiry are read on evinvest.ltd from the request
 * banking holds, so nothing the host renders can widen what gets allowed. Without a usable id
 * the host SDK would refuse the action anyway.
 */
export function MandateButton({ request, onReview }: { request: string | null; onReview: () => void }) {
  const t = useT();
  return (
    <GatedButton target={request} reason={t("walletMfe.noMandateRequest", "There is no access request to review here.")} onClick={onReview}>{t("walletMfe.reviewMandate", "Review access request")}</GatedButton>
  );
}
