import { PAY_INVOICE_TAG } from '../index';
import { ActionElement, type ActionButtonProps } from './action-element';

/** `invoice` is the invoice banking issued for this payment; `scope`, the scope it belongs to, pays from its own compartment. */
export type PayInvoiceButtonProps = ActionButtonProps & { invoice: string };

/**
 * Pay a banking invoice. The element renders the button; the payment happens on
 * evinvest.ltd in a popup, or in this page in inline mode, and its outcome comes back to
 * `onResult`.
 */
export function PayInvoiceButton({ invoice, ...props }: PayInvoiceButtonProps) {
  return <ActionElement tag={PAY_INVOICE_TAG} target={{ invoice }} {...props} />;
}
