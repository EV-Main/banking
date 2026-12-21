import { useLocale, useT } from "@evinvest/i18n/react";

import { ArrowUpDown } from "lucide-react";
import { useEffect, useId, useRef, useState, type FormEvent, type ReactNode } from "react";

import { Alert, AlertDescription, AlertTitle, Button, Field, FieldLabel, InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput, InputGroupText, NativeSelect, NativeSelectOption, ResourceError, Skeleton, Spinner } from "@evinvest/uikit";

import { moveFunds } from "@/entities/compartment/api/compartment-client";
import { amountProblem, MAIN, movableScopes, moveEnds, preselectedScope, type Direction } from "@/entities/compartment/lib/move";
import { errorMessage } from "@/shared/lib/api-client";
import { TAG } from "@/shared/lib/cache-tags";
import { formatUsd } from "@/shared/lib/money";
import { revalidateTag } from "@/shared/lib/resource";

import { fetchCompartments } from "../api/wallet-remote";
import type { ScopeUnit, WalletCompartment } from "../lib/parse";
import { inUnits } from "../lib/units";

export interface TransferRequest {
  from_scope: string;
  to_scope: string;
  amount: string;
}

type Compartments = { status: "loading" } | { status: "error" } | { status: "ready"; list: WalletCompartment[] };

/** The compartments a transfer joins, from the wallet origin; read again once `after` changes. */
function useCompartments(origin: string, after: unknown): { compartments: Compartments; retry: () => void } {
  const [compartments, setCompartments] = useState<Compartments>({ status: "loading" });
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let live = true;
    void fetchCompartments(origin).then((read) => {
      if (live) setCompartments((previous) => (read.ok ? { status: "ready", list: read.value } : previous.status === "ready" ? previous : { status: "error" }));
    });
    return () => {
      live = false;
    };
  }, [origin, attempt, after]);
  return { compartments, retry: () => setAttempt((n) => n + 1) };
}

function Side({ label, value, options, unit, disabled, onChange }: { label: string; value: WalletCompartment; options: readonly WalletCompartment[]; unit: ScopeUnit | null; disabled: boolean; onChange: (scope: string) => void }) {
  const t = useT();
  const locale = useLocale();
  const id = useId();
  const name = (c: WalletCompartment) => (c.scope === MAIN ? t("walletMfe.mainName", "Main") : c.name);
  return (
    <Field className="flex flex-col gap-2">
      <FieldLabel htmlFor={id}>{label}</FieldLabel>
      <div className="flex min-h-14 items-center gap-3 rounded-md border border-input px-3 focus-within:border-ring">
        {options.length > 1 ? (
          <NativeSelect id={id} value={value.scope} disabled={disabled} onChange={(event) => onChange(event.target.value)} wrapperClassName="min-w-0 flex-1" className="border-0 pl-0 shadow-none">
            {options.map((c) => (
              <NativeSelectOption key={c.scope} value={c.scope}>
                {name(c)}
              </NativeSelectOption>
            ))}
          </NativeSelect>
        ) : (
          <span id={id} className="min-w-0 flex-1 truncate text-sm text-ink">
            {name(value)}
          </span>
        )}
        <span className="flex min-w-32 shrink-0 flex-col items-end tabular-nums">
          <span className="text-sm text-ink">{formatUsd(value.available, locale)}</span>
          {unit && <span className="text-xs text-ink-soft">{inUnits(value.available, unit, locale)}</span>}
        </span>
      </div>
    </Field>
  );
}

interface TransferFormProps {
  /** Main first, then the scopes, as the wallet origin lists them. */
  compartments: readonly WalletCompartment[];
  /** A scope host's: the only compartment beside main it may move to or from. */
  scope: string | null;
  /** The last request, or the scope a link asked for, to start from. */
  initial: TransferRequest | null;
  preselect: string | null;
  busy: boolean;
  /** The refusal of the last try, in the transport's words. */
  error: ReactNode;
  /** Below the button while busy: what the person waits on. */
  status: ReactNode;
  onSubmit: (request: TransferRequest) => void;
}

/** From, To, Amount: exactly one side is main, so picking one side settles the other. */
function TransferForm({ compartments, scope, initial, preselect, busy, error, status, onSubmit }: TransferFormProps) {
  const t = useT();
  const locale = useLocale();
  const amountId = useId();
  const scopes = movableScopes(compartments).filter((c) => scope === null || c.scope === scope);
  const main = compartments.find((c) => c.scope === MAIN);
  const [other, setOther] = useState(() => (initial ? (initial.from_scope === MAIN ? initial.to_scope : initial.from_scope) : preselectedScope(preselect, scopes)));
  const [direction, setDirection] = useState<Direction>(initial?.to_scope === MAIN ? "out" : "in");
  const [amount, setAmount] = useState(initial?.amount ?? "");

  const picked = scopes.find((c) => c.scope === other) ?? scopes[0];
  if (main === undefined || picked === undefined) {
    return <p className="m-0 text-sm text-ink-soft">{t("walletAction.moveNoScopes", "There is no balance to move to or from yet.")}</p>;
  }
  const [from, to] = direction === "in" ? [main, picked] : [picked, main];
  const everything = [main, ...scopes];
  const problem = amountProblem(amount, from.available);

  // Picking main on one side makes the other a scope; picking a scope makes the other main.
  const choose = (side: "from" | "to") => (value: string) => {
    if (value !== MAIN) setOther(value);
    setDirection((side === "from") === (value === MAIN) ? "in" : "out");
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (busy || problem !== null) return;
    onSubmit({ ...moveEnds(picked.scope, direction), amount: amount.trim() });
  };

  return (
    <form className="flex flex-col gap-4" onSubmit={submit} noValidate>
      <div className="flex flex-col gap-1">
        <Side label={t("walletMfe.from", "From")} value={from} options={everything.filter((c) => c.scope !== to.scope)} unit={picked.unit} disabled={busy} onChange={choose("from")} />
        <Button
          type="button"
          variant="outline"
          size="sm"
          icon
          className="self-center rounded-full"
          aria-label={t("walletMfe.swap", "Swap From and To")}
          disabled={busy}
          onClick={() => setDirection((d) => (d === "in" ? "out" : "in"))}
        >
          <ArrowUpDown aria-hidden />
        </Button>
        <Side label={t("walletMfe.to", "To")} value={to} options={everything.filter((c) => c.scope !== from.scope)} unit={picked.unit} disabled={busy} onChange={choose("to")} />
      </div>
      <Field className="flex flex-col gap-2">
        <FieldLabel htmlFor={amountId}>{t("walletMfe.amount", "Amount")}</FieldLabel>
        <InputGroup>
          <InputGroupInput
            id={amountId}
            inputMode="decimal"
            autoComplete="off"
            placeholder="0.00"
            value={amount}
            disabled={busy}
            aria-invalid={amount !== "" && problem !== null}
            onChange={(event) => setAmount(event.target.value)}
          />
          <InputGroupAddon align="inline-end">
            <InputGroupButton disabled={busy} className="text-primary-ink" onClick={() => setAmount(from.available)}>
              {t("walletMfe.max", "Max")}
            </InputGroupButton>
            <InputGroupText>USD</InputGroupText>
          </InputGroupAddon>
        </InputGroup>
        {amount !== "" && problem === "exceeds" && (
          <p role="alert" className="m-0 text-sm text-accent-error">
            {t("walletAction.moveExceeds", "That is more than is available.")}
          </p>
        )}
        <p className="m-0 text-xs tabular-nums text-ink-soft">
          {t("walletAction.moveAvailable", "Available: {amount}", { amount: formatUsd(from.available, locale) })}
          {picked.unit && ` · ${inUnits(from.available, picked.unit, locale)}`}
        </p>
      </Field>
      {error}
      <Button type="submit" disabled={busy || problem !== null} aria-busy={busy}>
        {busy ? <Spinner aria-hidden /> : null}
        {t("walletMfe.transfer", "Transfer")}
      </Button>
      {busy && status}
    </form>
  );
}

/** The transfer that ran, with the compartments as the wallet origin reads them after it. */
function TransferDone({ moved, compartments }: { moved: TransferRequest; compartments: Compartments }) {
  const t = useT();
  const locale = useLocale();
  const list = compartments.status === "ready" ? compartments.list : [];
  const name = (scope: string) => (scope === MAIN ? t("walletMfe.mainName", "Main") : (list.find((c) => c.scope === scope)?.name ?? scope));
  const now = [moved.from_scope, moved.to_scope].flatMap((scope) => {
    const c = list.find((one) => one.scope === scope);
    return c ? [`${name(scope)} ${formatUsd(c.available, locale)}`] : [];
  });
  return (
    <Alert variant="success" role="status">
      <AlertTitle>{t("walletMfe.moved", "Moved {amount} to {to}", { amount: formatUsd(moved.amount, locale), to: name(moved.to_scope) })}</AlertTitle>
      {now.length > 0 && <AlertDescription className="tabular-nums">{now.join(" · ")}</AlertDescription>}
    </Alert>
  );
}

/** What a transport hands the transfer: how far its act got, and how to send one. */
export interface TransferAct {
  busy: boolean;
  error: ReactNode;
  status: ReactNode;
  /** The act that ran; the form gives way to it. */
  done: TransferRequest | null;
  send: (request: TransferRequest) => void;
}

/** The transfer on any transport: the compartments it joins, the form, and what ran. */
export function Transfer({ origin, scope, initial, preselect, act }: { origin: string; scope: string | null; initial: TransferRequest | null; preselect: string | null; act: TransferAct }) {
  const t = useT();
  const { compartments, retry } = useCompartments(origin, act.done);
  if (act.done) return <TransferDone moved={act.done} compartments={compartments} />;
  if (compartments.status === "loading") return <Skeleton className="h-72 w-full" />;
  if (compartments.status === "error") return <ResourceError message={t("walletMfe.balanceUnavailable", "Your balance could not be loaded.")} onRetry={retry} />;
  return <TransferForm compartments={compartments.list} scope={scope} initial={initial} preselect={preselect} busy={act.busy} error={act.error} status={act.status} onSubmit={act.send} />;
}

type FirstParty = { phase: "editing"; error: unknown; refused: boolean } | { phase: "sending" } | { phase: "done"; moved: TransferRequest; id: string | null };

/**
 * A transfer on the wallet's own pages: the first-party move route, which keeps money inside
 * the person's claim and so asks for no step-up. One idempotency key per set of terms: a retry
 * after a dropped answer repeats the same move; other terms, or a move the ledger refused
 * (final), take a fresh one, since the hub answers a key reused with other terms as a conflict.
 */
export function FirstPartyTransfer({ origin, preselect, onDone }: { origin: string; preselect: string | null; onDone: (id: string | null) => void }) {
  const t = useT();
  const [state, setState] = useState<FirstParty>({ phase: "editing", error: null, refused: false });
  const [last, setLast] = useState<TransferRequest | null>(null);
  const key = useRef<{ terms: string; key: string } | null>(null);

  const send = async (request: TransferRequest) => {
    const terms = JSON.stringify(request);
    if (key.current?.terms !== terms) key.current = { terms, key: crypto.randomUUID() };
    setLast(request);
    setState({ phase: "sending" });
    try {
      const moved = await moveFunds({ ...request, idempotency_key: key.current.key });
      revalidateTag(TAG.wallet, TAG.operations);
      if (moved.state === "failed") {
        key.current = null;
        setState({ phase: "editing", error: null, refused: true });
        return;
      }
      setState({ phase: "done", moved: request, id: moved.id ?? null });
      onDone(moved.id ?? null);
    } catch (error) {
      setState({ phase: "editing", error, refused: false });
    }
  };

  const failure =
    state.phase !== "editing" ? null : state.refused ? t("walletAction.moveFailed", "The move did not go through. Nothing was moved — you can try again.") : state.error !== null ? errorMessage(state.error, t) : null;
  const act: TransferAct = {
    busy: state.phase === "sending",
    error: failure && (
      <Alert variant="destructive" role="alert">
        <AlertDescription>{failure}</AlertDescription>
      </Alert>
    ),
    status: null,
    done: state.phase === "done" ? state.moved : null,
    send: (request) => void send(request),
  };
  return <Transfer origin={origin} scope={null} initial={last} preselect={preselect} act={act} />;
}
