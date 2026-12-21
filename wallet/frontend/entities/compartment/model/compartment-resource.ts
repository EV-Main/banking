"use client";

import { fetchCompartments } from "@/entities/compartment/api/compartment-client";
import { TAG } from "@/shared/lib/cache-tags";
import { defineResource } from "@/shared/lib/resource";

// What each compartment holds is part of what the account holds: a move names `wallet`.
export const compartmentsResource = defineResource({
  name: "wallet.compartments",
  fetch: fetchCompartments,
  tags: [TAG.wallet],
});
