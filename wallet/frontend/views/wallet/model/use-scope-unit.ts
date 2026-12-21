"use client";

import { compartmentsResource } from "@/entities/compartment/model/compartment-resource";
import type { ScopeUnit } from "@/entities/compartment/lib/units";
// The parser alone: the slice's barrel would pull the element's copy into every route using this.
import { parseCompartments } from "@/features/wallet-mfe/lib/parse";
import { useResource } from "@/shared/lib/resource";

/** The units a scope's figures are shown in beside the dollars; null until the list arrives, and for a scope without any. */
export function useScopeUnit(scope: string | null | undefined): ScopeUnit | null {
  const compartments = useResource(compartmentsResource);
  if (!compartments.data || !scope) return null;
  return parseCompartments(compartments.data).find((c) => c.scope === scope)?.unit ?? null;
}
