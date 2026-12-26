-- 0077: move-in limits by KYC level. Expand only, and it changes no limit: the table starts
-- empty, and a level with no row here is held to `scope_policies.max_per_move` /
-- `max_moved_in_24h` (1000 / 5000 USDT for `invest` and `sa`, migration 0061), as before.
-- An operator writes the higher levels' rows by hand once the owner confirms the numbers:
-- docs/scope-kyc-limits.defaults.sql, docs/RUNBOOK-scope-policy.md.
--
-- Levels 2 and 3 only: the limits below them stay in `scope_policies`, so they have one home.
-- Amounts are 18-dp USDT base units as TEXT, as there, and at most 30 digits, so each one fits
-- the u128 the code reads it into.
--
-- REVERSIBILITY: to undo the limits, DELETE FROM scope_kyc_limits; every level is then back on
--   the `scope_policies` limits. Do NOT drop the table under this image: every scope read names
--   it, so wallets, balances, moves, charges, holds, payouts and invoices would all fail.
--   Rolling the image back needs, as `postgres`, BEFORE the older image starts:
--   DELETE FROM _sqlx_migrations WHERE version = 77;
--   DROP TABLE IF EXISTS scope_kyc_limits; only AFTER the older image runs everywhere.
SET LOCAL lock_timeout = '3s';

CREATE TABLE IF NOT EXISTS scope_kyc_limits (
	scope            TEXT NOT NULL REFERENCES scopes (id),
	kyc_level        INTEGER NOT NULL CHECK (kyc_level BETWEEN 2 AND 3),
	max_per_move     TEXT NOT NULL CHECK (max_per_move ~ '^[1-9][0-9]{0,29}$'),
	max_moved_in_24h TEXT NOT NULL CHECK (max_moved_in_24h ~ '^[1-9][0-9]{0,29}$'),
	updated_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
	PRIMARY KEY (scope, kyc_level),
	CHECK (max_per_move::numeric <= max_moved_in_24h::numeric)
);
