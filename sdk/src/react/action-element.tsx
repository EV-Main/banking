import { RemoteElement, type AttributeValue } from '@evinvest/mfe/react';
import type { ReactNode } from 'react';

import { INLINE_ACTIONS_ATTRIBUTE, WALLET_API_VERSION, type WalletActionMode, type WalletActionOutcome } from '../index';
import { actionEvents, inlineActions } from './listeners';

/** What every wallet button takes besides the id of what it acts on. */
export interface ActionButtonProps {
  /** Bundle URL from the wallet registry (`walletEntry(entries, …)`). */
  scriptUrl: string;
  scope?: string;
  /**
   * Default `'popup'`. `'inline'` lets the element take the action in this page when
   * banking allows it for this host; otherwise it still goes to the popup.
   */
  mode?: WalletActionMode;
  /** The action finished, failed or was abandoned, in its popup or in the page. */
  onResult: (outcome: WalletActionOutcome) => void;
  /** Where results must come from; only for a staging stand. */
  origin?: string;
  /** Default `WALLET_API_VERSION`: an older element is refused and `fallback` stays. */
  minApiVersion?: number;
  className?: string;
  fallback?: ReactNode;
}

interface ActionElementProps extends ActionButtonProps {
  tag: string;
  /** The element's own id attribute, e.g. `{ invoice }` or `{ request }`. */
  target: Readonly<Record<string, AttributeValue>>;
}

/** Internal: the one element for every wallet button. Not exported from the package. */
export function ActionElement({
  tag,
  target,
  scriptUrl,
  scope,
  mode = 'popup',
  onResult,
  origin,
  minApiVersion = WALLET_API_VERSION,
  className,
  fallback = null,
}: ActionElementProps) {
  return (
    <RemoteElement
      tag={tag}
      scriptUrl={scriptUrl}
      minApiVersion={minApiVersion}
      {...(className === undefined ? {} : { className })}
      attributes={{ ...target, scope, [INLINE_ACTIONS_ATTRIBUTE]: inlineActions(mode) }}
      events={actionEvents({ onResult, origin, mode })}
      fallback={fallback}
    />
  );
}
