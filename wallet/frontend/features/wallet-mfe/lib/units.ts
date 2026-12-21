import type { Locale } from "@evinvest/i18n";

import { intlLocale } from "@/shared/lib/intl-locale";

import type { ScopeUnit } from "./parse";

/** A USD figure in a scope's own units, `≈ 480.00 SAT`: a view of the money, so a float is enough. */
export function inUnits(usd: string, unit: ScopeUnit, locale: Locale): string {
  const units = (Number(usd) * 1e6) / unit.usdMicros;
  return `≈ ${new Intl.NumberFormat(intlLocale(locale), { minimumFractionDigits: 2, maximumFractionDigits: 2 }).format(units)} ${unit.symbol}`;
}
