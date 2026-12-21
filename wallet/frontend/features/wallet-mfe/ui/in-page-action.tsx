import { useT } from "@evinvest/i18n/react";

import { useEffect, useId, useRef, type KeyboardEvent } from "react";

import { X } from "lucide-react";

import { Alert, AlertTitle, Button, Card, CardContent, CardHeader, CardTitle } from "@evinvest/uikit";

import type { ScopeUnit } from "@/entities/compartment/lib/units";
import { ConfirmStep, directForm, IntentErrorAlert, StepupSurface, useIntentFlow, type IntentFlowControls } from "@/features/wallet-intent";

import { intentClientFor } from "../api/wallet-intents";
import { escapeCloses } from "../lib/escape-closes";
import { closedAction, type ClosedAction } from "../lib/wallet-result";
import type { WalletAction } from "../lib/wallet-action";
import { useCompartments } from "../model/use-compartments";
import { ActionRoot } from "./action-root";
import type { ActionFormProps } from "./form-parts";
import { MandateForm } from "./mandate-form";
import { PayForm } from "./pay-form";
import { Transfer, type TransferAct } from "./transfer";
import { WithdrawForm } from "./withdraw-form";

export interface InPageActionProps {
  /** The wallet origin: the BFF the intents go to. */
  origin: string;
  /** The wallet stylesheet next to the bundle, adopted into the closed root. */
  sheetHref: string;
  /**
   * The element's `scope`, which a move and a payment name in their params. The BFF takes the
   * host's scope from the page's origin and refuses params that name another.
   */
  scope: string | null;
  action: WalletAction;
  invoice: string | null;
  request: string | null;
  /** How the action ended, read from the flow at the moment the form closes. */
  onClose: (closed: ClosedAction) => void;
  /** The BFF ran the act: the figures around the form are stale from here on. */
  onDone: () => void;
  /** The same action as an `ev:wallet-action` offer, for when the step-up cannot load here. */
  onFallback: () => void;
}

function ActionForm({ props, controls, onCancel }: { props: InPageActionProps; controls: IntentFlowControls<WalletAction>; onCancel: () => void }) {
  const { flow } = controls;
  const form: ActionFormProps = {
    draft: controls.draft,
    busy: flow.phase === "creating",
    error: flow.phase === "editing" ? flow.error : null,
    onSubmit: (request) => controls.submit(request, false),
    onCancel,
  };
  switch (props.action) {
    case "move":
      throw new Error("a transfer is not an action form");
    // `actionMode` opens it only with a scope; the popup handles the rest.
    case "pay":
      return props.scope === null ? null : <PayForm {...form} scope={props.scope} invoice={props.invoice} />;
    case "mandate":
      return <MandateForm {...form} request={props.request} />;
    case "withdraw":
      return <WithdrawForm {...form} origin={props.origin} />;
  }
}

/**
 * The transfer goes straight through: the form is the consent, so its intent is confirmed at
 * once, or its step-up opens when the BFF asks for one. Only an unclear outcome or changed
 * terms bring up the terms screen.
 */
function IntentTransfer({ origin, scope, unit, controls }: { origin: string; scope: string; unit: ScopeUnit | null; controls: IntentFlowControls<WalletAction> }) {
  const t = useT();
  const form = directForm(controls);
  const draft = controls.draft?.kind === "move" ? controls.draft.params : null;
  const done = controls.flow.phase === "done";
  if (form === null && !done) return <ConfirmStep kind="move" controls={controls} unit={unit} />;
  const act: TransferAct = {
    busy: form !== null && form.busy,
    error: form && <IntentErrorAlert error={form.error} />,
    status: controls.stepping && (
      <p role="status" className="m-0 text-center text-xs text-ink-soft">
        {t("walletMfe.stepupWaiting", "Confirm the transfer in the window that opened.")}
      </p>
    ),
    done: done ? draft : null,
    send: (params) => controls.submit({ kind: "move", params }, true),
  };
  return <Transfer origin={origin} scope={scope} initial={draft} preselect={scope} act={act} />;
}

/**
 * After a phase change, focus back on the form when the element that held it went away (the
 * Review or Confirm button is replaced by the next step) and nothing else took it: left on the
 * body, Escape and Tab would start from the top of the host page. Focus the person moved into
 * the host page, or that is still on an element inside the form, stays where it is.
 */
function useFocusAcrossPhases(phase: string) {
  const region = useRef<HTMLDivElement>(null);
  const shown = useRef(phase);
  useEffect(() => {
    if (shown.current === phase) return;
    shown.current = phase;
    const card = region.current;
    const root = card?.getRootNode();
    if (!card || !(root instanceof ShadowRoot) || root.activeElement !== null) return;
    const outside = document.activeElement;
    if (outside === null || outside === document.body) card.focus();
  }, [phase]);
  return region;
}

/** One money action inside the host page: the form, the BFF's terms, the confirm. */
export function InPageAction(props: InPageActionProps) {
  const t = useT();
  const titleId = useId();
  // The host hears the answer when the form closes, as the flow then stands.
  const controls = useIntentFlow<WalletAction>(intentClientFor(props.origin), props.onDone);
  const region = useFocusAcrossPhases(controls.flow.phase);
  const { compartments } = useCompartments(props.origin, null);
  // Units are a view beside the dollars; terms read before the list arrives show none.
  const unit = compartments.status === "ready" && props.action !== "withdraw" ? (compartments.list.find((c) => c.scope === props.scope)?.unit ?? null) : null;
  const editing = controls.flow.phase === "editing" || controls.flow.phase === "creating";
  const transfer = props.action === "move" ? directForm(controls) : null;
  const closable = transfer ? !transfer.busy : escapeCloses(controls.flow.phase);
  const close = () => props.onClose(closedAction(controls.flow));
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key !== "Escape" || !closable) return;
    // The page around the form has its own Escape handlers; this one is the form's alone.
    event.stopPropagation();
    event.preventDefault();
    close();
  };
  const titles: Record<WalletAction, string> = {
    move: t("walletMfe.transfer", "Transfer"),
    pay: t("walletMfe.payInvoice", "Pay invoice"),
    mandate: t("walletMfe.mandateTitle", "Allow a service to use your funds"),
    withdraw: t("ui.withdraw", "Withdraw"),
  };
  // The step-up element stays outside the closed root: its styles live in the document's head
  // and its focus trap works through `document`, neither of which reaches inside.
  return (
    <>
      <ActionRoot sheetHref={props.sheetHref}>
        <Card ref={region} role="region" aria-labelledby={titleId} tabIndex={-1} className="outline-none" onKeyDown={onKeyDown}>
          <CardHeader className="flex flex-row items-center justify-between gap-2">
            <CardTitle id={titleId}>{titles[props.action]}</CardTitle>
            {closable && (
              <Button type="button" variant="ghost" size="sm" icon aria-label={t("walletMfe.close", "Close")} onClick={close}>
                <X aria-hidden />
              </Button>
            )}
          </CardHeader>
          <CardContent>
            {props.action === "move" && props.scope !== null ? (
              <IntentTransfer origin={props.origin} scope={props.scope} unit={unit} controls={controls} />
            ) : editing ? (
              <ActionForm props={props} controls={controls} onCancel={close} />
            ) : controls.flow.phase === "done" ? (
              <div className="flex flex-col items-start gap-4">
                <Alert variant="success" role="status">
                  <AlertTitle>{t("walletAction.done", "Done")}</AlertTitle>
                </Alert>
                <Button type="button" onClick={close}>
                  {t("walletMfe.close", "Close")}
                </Button>
              </div>
            ) : (
              <ConfirmStep kind={props.action} controls={controls} unit={unit} />
            )}
          </CardContent>
        </Card>
      </ActionRoot>
      <StepupSurface dialog={controls.stepupDialog} scopeHost={{ origin: props.origin, handoff: props.onFallback }} />
    </>
  );
}
