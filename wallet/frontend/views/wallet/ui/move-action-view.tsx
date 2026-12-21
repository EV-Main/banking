"use client";

import { useT } from "@evinvest/i18n/react";

import { Skeleton } from "@evinvest/uikit";

import { ActionFrame, useWalletAction } from "@/features/wallet-action";
import { FirstPartyTransfer } from "@/features/wallet-mfe";
import { cn } from "@/shared/lib/cn";
import { useHydrated } from "@/shared/lib/use-hydrated";
import { WALLET_CARD } from "@/views/wallet/ui/wallet-chrome";

/**
 * Transferring between `main` and one scope's compartment, as a money action on
 * evinvest.ltd. The amount is typed here; the URL may only preselect a scope, and only one
 * the server's own list offers. The move's id goes back as the reference once the hub has
 * recorded it — recorded, not necessarily posted: the host re-reads its own backend.
 */
export function MoveActionView() {
  const t = useT();
  const hydrated = useHydrated();
  const { params, finished, finish } = useWalletAction();
  return (
    <ActionFrame params={params} finished={finished} finish={finish}>
      <section className={cn(WALLET_CARD, "flex flex-col gap-4 p-4.5 lg:p-6")}>
        <h1 className="text-lg font-semibold text-ink">{t("walletMfe.transfer", "Transfer")}</h1>
        {hydrated ? <FirstPartyTransfer origin={window.location.origin} preselect={params.scope} onDone={(id) => finish("done", id)} /> : <Skeleton className="h-72" />}
      </section>
    </ActionFrame>
  );
}
