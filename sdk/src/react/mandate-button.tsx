import { MANDATE_TAG } from '../index';
import { ActionElement, type ActionButtonProps } from './action-element';

/** `request` is the mandate request banking stored for the service; its terms are read from it, server-side. */
export type MandateButtonProps = ActionButtonProps & { request: string };

/** Grant the mandate a service asked for. Like `PayInvoiceButton`, the element renders the button. */
export function MandateButton({ request, ...props }: MandateButtonProps) {
  return <ActionElement tag={MANDATE_TAG} target={{ request }} {...props} />;
}
