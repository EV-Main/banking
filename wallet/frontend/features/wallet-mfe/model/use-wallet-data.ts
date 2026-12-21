import { useCallback, useEffect, useRef, useState } from "react";

import { fetchBalance, fetchCompartments, fetchHistory } from "../api/wallet-remote";
import type { WalletBalance, WalletCompartment, WalletHistory } from "../lib/parse";

export type WalletData =
  | { status: "loading" }
  | { status: "signed_out" }
  | { status: "error" }
  | { status: "ready"; balance: WalletBalance | null; compartments: WalletCompartment[] | null; history: WalletHistory | null; refreshFailed: boolean };

/**
 * Balance, compartments and history from the wallet origin. A failed refresh keeps the figures
 * already on screen and flags them, rather than blanking a balance the reader was looking at.
 *
 * Re-reads when the host window regains focus (a money action in a popup on evinvest.ltd hands
 * focus back here when it closes) and when `revision` moves: an action that ran in this page.
 */
export function useWalletData(origin: string, revision: number): { data: WalletData; reload: () => void } {
  const [data, setData] = useState<WalletData>({ status: "loading" });
  const generation = useRef(0);

  const reload = useCallback(() => {
    const mine = ++generation.current;
    void Promise.all([fetchBalance(origin), fetchCompartments(origin), fetchHistory(origin)]).then(([balance, compartments, history]) => {
      // A slower, older read must not overwrite a newer one.
      if (mine !== generation.current) return;
      const reads = [balance, compartments, history];
      if (reads.some((read) => !read.ok && read.reason === "signed_out")) {
        setData({ status: "signed_out" });
        return;
      }
      setData((previous) => {
        const kept = previous.status === "ready" ? previous : null;
        if (reads.every((read) => !read.ok)) return kept ? { ...kept, refreshFailed: true } : { status: "error" };
        return {
          status: "ready",
          balance: balance.ok ? balance.value : (kept?.balance ?? null),
          compartments: compartments.ok ? compartments.value : (kept?.compartments ?? null),
          history: history.ok ? history.value : (kept?.history ?? null),
          refreshFailed: reads.some((read) => !read.ok),
        };
      });
    });
  }, [origin]);

  useEffect(() => {
    const counter = generation;
    reload();
    window.addEventListener("focus", reload);
    return () => {
      window.removeEventListener("focus", reload);
      // Drops the answer of a read still in flight when the element goes away. The ref
      // object is captured above, so the cleanup bumps the live counter, not a copy.
      counter.current++;
    };
  }, [reload, revision]);

  return { data, reload };
}
