-- 0075: a scope's unit; SPILL on mandates; what a person-started hold or charge took from
-- `main`; the REFUND payout reason. Expand only: existing rows spilled nothing and were not
-- marked as started by a person, which is what the defaults say.
--
-- REVERSIBILITY: DROP TABLE IF EXISTS scope_units; ALTER TABLE scope_holds DROP COLUMN IF EXISTS
--   spilled, DROP COLUMN IF EXISTS started_by_person; the same for scope_charges; ALTER TABLE
--   money_events DROP COLUMN IF EXISTS spilled; the CHECKs back
--   to their 0057/0058/0064 forms once no row carries 'spill' or 'refund'. Rolling the image
--   back also needs, as `postgres`, BEFORE the older image starts:
--   DELETE FROM _sqlx_migrations WHERE version = 75;
SET LOCAL lock_timeout = '3s';

CREATE TABLE IF NOT EXISTS scope_units (
	scope        TEXT PRIMARY KEY REFERENCES scopes (id),
	name         TEXT NOT NULL CHECK (char_length(name) BETWEEN 1 AND 32),
	symbol       TEXT NOT NULL CHECK (symbol ~ '^[A-Z0-9]{1,8}$'),
	usd_micros   BIGINT NOT NULL CHECK (usd_micros > 0),
	published_by TEXT NOT NULL,
	updated_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);

ALTER TABLE scope_mandates
	DROP CONSTRAINT IF EXISTS scope_mandates_operations_check,
	ADD CONSTRAINT scope_mandates_operations_check CHECK (
		cardinality(operations) BETWEEN 1 AND 4
		AND operations <@ ARRAY['reserve', 'charge', 'book_fill', 'spill']
		AND (NOT 'spill' = ANY (operations) OR operations && ARRAY['reserve', 'charge'])
	);
ALTER TABLE scope_mandate_requests
	DROP CONSTRAINT IF EXISTS scope_mandate_requests_operations_check,
	ADD CONSTRAINT scope_mandate_requests_operations_check CHECK (
		cardinality(operations) BETWEEN 1 AND 4
		AND operations <@ ARRAY['reserve', 'charge', 'book_fill', 'spill']
		AND (NOT 'spill' = ANY (operations) OR operations && ARRAY['reserve', 'charge'])
	);

ALTER TABLE scope_holds
	ADD COLUMN IF NOT EXISTS spilled           TEXT NOT NULL DEFAULT '0' CHECK (spilled ~ '^(0|[1-9][0-9]*)$'),
	ADD COLUMN IF NOT EXISTS started_by_person BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE scope_charges
	ADD COLUMN IF NOT EXISTS spilled           TEXT NOT NULL DEFAULT '0' CHECK (spilled ~ '^(0|[1-9][0-9]*)$'),
	ADD COLUMN IF NOT EXISTS started_by_person BOOLEAN NOT NULL DEFAULT FALSE;
-- A user's charges still taking from `main`: promised away from it in every spend check.
CREATE INDEX IF NOT EXISTS scope_charges_pending_spill_idx ON scope_charges (user_id) WHERE state = 'pending' AND spilled <> '0';

ALTER TABLE money_events ADD COLUMN IF NOT EXISTS spilled TEXT CHECK (spilled ~ '^(0|[1-9][0-9]*)$');

ALTER TABLE scope_payouts
	DROP CONSTRAINT IF EXISTS scope_payouts_reason_check,
	ADD CONSTRAINT scope_payouts_reason_check CHECK (reason IN ('redemption', 'book', 'fee_rebate', 'refund', 'approved'));
