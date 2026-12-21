// The reads the wallet element shows, parsed at the edge. The element runs on hosts that
// ship on their own releases, against a BFF that ships on ours, so a body is read field by
// field and anything malformed reads as absent instead of being trusted through a cast.
//
// Pure and import-free so `node --test` runs it as is.

/** Decimal USDT strings, exactly as the wire sent them — display only. */
export interface WalletBalance {
  available: string;
  pendingWithdrawal: string;
  inCompartments: string;
  total: string;
}

/** A scope's own currency: USD figures are shown beside `usd / (usdMicros / 1e6)` of it. */
export interface ScopeUnit {
  name: string;
  symbol: string;
  usdMicros: number;
}

/** One compartment: `main` or a scope's. Decimal USDT strings, display only. */
export interface WalletCompartment {
  scope: string;
  name: string;
  available: string;
  held: string;
  total: string;
  unit: ScopeUnit | null;
}

export interface WalletOperation {
  id: string;
  kind: string;
  state: string;
  /** Unix seconds; 0 when the hub never stamped one. */
  createdAt: number;
  /** A magnitude; the sign is the kind's. */
  amount: string;
  /** deposit, withdrawal: the rail; "" otherwise. */
  network: string;
  /** The compartment the row belongs to: `main` for deposits and withdrawals, the other one for the rest. */
  scope: string;
  /** move, spill, spill_return: the two ends; "" for the other kinds. */
  fromScope: string;
  toScope: string;
  /** charge: the service's words for it; "" otherwise. */
  memo: string;
}

export interface WalletHistory {
  operations: WalletOperation[];
  /** The history is longer than what came back. */
  truncated: boolean;
}

// A wire decimal: optional sign, digits, optional fraction. Anything else is not shown as money.
const DECIMAL = /^-?\d+(?:\.\d+)?$/;
// An operation amount is a magnitude — the kind carries the sign — so a minus means the body
// is not what the contract says, and the row shows no figure rather than a double sign.
const MAGNITUDE = /^\d+(?:\.\d+)?$/;

function field(source: unknown, key: string): unknown {
  return typeof source === "object" && source !== null ? Reflect.get(source, key) : undefined;
}

function decimal(raw: unknown): string {
  return typeof raw === "string" && DECIMAL.test(raw) ? raw : "0";
}

function text(raw: unknown, max = 128): string {
  return typeof raw === "string" && raw.length <= max ? raw : "";
}

/** The BFF renders i64 seconds as text so no client has to survive 2^53. */
function unixSeconds(raw: unknown): number {
  const n = typeof raw === "number" ? raw : typeof raw === "string" ? Number(raw) : NaN;
  return Number.isFinite(n) && n > 0 ? Math.floor(n) : 0;
}

/** `GET /api/wallet` → the balance split, or null when the body carries none. */
export function parseWalletBalance(body: unknown): WalletBalance | null {
  const balance = field(body, "balance");
  if (typeof balance !== "object" || balance === null) return null;
  return {
    available: decimal(field(balance, "available")),
    pendingWithdrawal: decimal(field(balance, "pending_withdrawal")),
    inCompartments: decimal(field(balance, "in_compartments")),
    total: decimal(field(balance, "total")),
  };
}

// More rows than the element ever asks for means the body is not what it asked for.
const MAX_OPERATIONS = 200;

/** `GET /api/operations` → the timeline, newest first; rows without an id are dropped. */
export function parseWalletHistory(body: unknown): WalletHistory {
  const raw = field(body, "operations");
  const rows = Array.isArray(raw) ? raw.slice(0, MAX_OPERATIONS) : [];
  const operations: WalletOperation[] = [];
  for (const row of rows) {
    const id = text(field(row, "id"), 256);
    if (id === "") continue;
    const amount = field(row, "amount");
    operations.push({
      id,
      kind: text(field(row, "kind")),
      state: text(field(row, "state")),
      createdAt: unixSeconds(field(row, "created_at")),
      amount: typeof amount === "string" && MAGNITUDE.test(amount) ? amount : "",
      network: text(field(row, "network"), 32),
      scope: text(field(row, "scope")),
      fromScope: text(field(row, "from_scope")),
      toScope: text(field(row, "to_scope")),
      memo: text(field(row, "memo"), 256),
    });
  }
  return { operations, truncated: field(body, "truncated") === true };
}

const SCOPE = /^[A-Za-z0-9_-]{1,128}$/;
const MICROS = /^[1-9]\d{0,15}$/;

function scopeUnit(raw: unknown): ScopeUnit | null {
  const symbol = text(field(raw, "symbol"), 16);
  const micros = field(raw, "usd_micros");
  const usdMicros = typeof micros === "number" ? micros : typeof micros === "string" && MICROS.test(micros) ? Number(micros) : NaN;
  if (symbol === "" || !Number.isSafeInteger(usdMicros) || usdMicros <= 0) return null;
  return { name: text(field(raw, "name")) || symbol, symbol, usdMicros };
}

/** `GET /api/wallet/compartments` → main first, then the scopes; rows without a usable scope are dropped. */
export function parseCompartments(body: unknown): WalletCompartment[] {
  const raw = field(body, "compartments");
  const compartments: WalletCompartment[] = [];
  for (const row of Array.isArray(raw) ? raw : []) {
    const scope = text(field(row, "scope"));
    if (!SCOPE.test(scope)) continue;
    compartments.push({
      scope,
      name: text(field(row, "display_name")) || scope,
      available: decimal(field(row, "available")),
      held: decimal(field(row, "held")),
      total: decimal(field(row, "total")),
      unit: scopeUnit(field(row, "unit")),
    });
  }
  return compartments;
}

const NETWORK = /^[a-z0-9_-]{1,32}$/;

/** `GET /api/wallet` → the rails a withdrawal can leave on, by network id, in the hub's order. */
export function parseWithdrawNetworks(body: unknown): string[] {
  const raw = field(body, "withdrawable");
  const networks = (Array.isArray(raw) ? raw : [])
    .map((rail) => field(rail, "network"))
    .filter((network): network is string => typeof network === "string" && NETWORK.test(network));
  return [...new Set(networks)];
}

/** `GET /api/auth/session` → whether the shell still knows a signed-in user. */
export function parseSignedIn(body: unknown): boolean {
  return field(body, "authenticated") === true;
}
