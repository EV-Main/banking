-- 0077: move-in limits by KYC level. Expand only, and it changes no limit: the table starts
-- empty, and a level with no row here is held to `scope_policies.max_per_move` /
-- `max_moved_in_24h` (1000 / 5000 USDT for `invest` and `sa`, migration 0061), as before.
-- An operator writes the higher levels' rows by hand once the owner confirms the numbers:
-- docs/scope-kyc-limits.defaults.sql, docs/RUNBOOK-scope-policy.md.
--
-- Levels 2 and 3 only: level 1's limits stay in `scope_policies` so they have one home, and
-- level 0 moves nothing in. Amounts are 18-dp USDT base units as TEXT, as there.
--
-- REVERSIBILITY: DROP TABLE IF EXISTS scope_kyc_limits; every level goes back to the
--   `scope_policies` limits, and the rows are lost. Rolling the image back also needs, as
--   `postgres`, BEFORE the older image starts:
--   DELETE FROM _sqlx_migrations WHERE version = 77;
SET LOCAL lock_timeout = '3s';

CREATE TABLE IF NOT EXISTS scope_kyc_limits (
	scope            TEXT NOT NULL REFERENCES scopes (id),
	kyc_level        INTEGER NOT NULL CHECK (kyc_level BETWEEN 2 AND 3),
	max_per_move     TEXT NOT NULL CHECK (max_per_move ~ '^[1-9][0-9]*$'),
	max_moved_in_24h TEXT NOT NULL CHECK (max_moved_in_24h ~ '^[1-9][0-9]*$'),
	updated_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
	PRIMARY KEY (scope, kyc_level)
);
