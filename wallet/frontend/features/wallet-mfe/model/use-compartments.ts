import { useEffect, useState } from "react";

import { fetchCompartments } from "../api/wallet-remote";
import type { WalletCompartment } from "../lib/parse";

export type Compartments = { status: "loading" } | { status: "error" } | { status: "ready"; list: WalletCompartment[] };

/** The compartments, from the wallet origin; read again once `after` changes. */
export function useCompartments(origin: string, after: unknown): { compartments: Compartments; retry: () => void } {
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
