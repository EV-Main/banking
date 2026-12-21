"use client";

import { useT } from "@evinvest/i18n/react";

import { useState } from "react";

import { Dialog, DialogContent, DialogHeader, DialogTitle, Skeleton } from "@evinvest/uikit";

import { FirstPartyTransfer, WalletPanel, walletActionHref, type WalletAction } from "@/features/wallet-mfe";
import { cn } from "@/shared/lib/cn";
import { useHydrated } from "@/shared/lib/use-hydrated";
import { PAGE_CONTENT_WIDTH, PAGE_PAD } from "@/shared/ui/page-frame";

// The panel needs an absolute origin to build its BFF and action URLs, and only the browser
// knows the public one behind the conductor, so the server render holds a placeholder.
export function WalletHostView() {
  const t = useT();
  const hydrated = useHydrated();
  const [transferring, setTransferring] = useState(false);
  const [revision, setRevision] = useState(0);
  const onAction = (action: WalletAction) => (action === "move" ? setTransferring(true) : openAction(action));
  return (
    <div className={cn(PAGE_PAD, PAGE_CONTENT_WIDTH)}>
      {hydrated ? (
        <>
          <WalletPanel origin={window.location.origin} scope={null} onAction={onAction} revision={revision} />
          <Dialog open={transferring} onOpenChange={setTransferring}>
            <DialogContent className="sm:max-w-md">
              <DialogHeader>
                <DialogTitle>{t("walletMfe.transfer", "Transfer")}</DialogTitle>
              </DialogHeader>
              <FirstPartyTransfer origin={window.location.origin} preselect={null} onDone={() => setRevision((n) => n + 1)} />
            </DialogContent>
          </Dialog>
        </>
      ) : (
        <Skeleton className="h-64 w-full rounded-xl" />
      )}
    </div>
  );
}

// The element's own fallback when no host takes the action (`mfe/wallet/entry.tsx`): on
// evinvest.ltd an action runs in place, and the action page honours `return_to` only on
// its own origin.
function openAction(action: WalletAction) {
  const url = new URL(walletActionHref(window.location.origin, action));
  url.searchParams.set("return_to", window.location.origin + window.location.pathname);
  window.location.assign(url.href);
}
