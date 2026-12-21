-- 0076: a refund names the charge it gives back and what of it returns to `main`; a book fill
-- names the user it filled into. Expand only. A book fill recorded before this names no
-- receiver and stays out of the receiver's activity.
--
-- REVERSIBILITY: ALTER TABLE scope_payouts DROP CONSTRAINT IF EXISTS scope_payouts_refund_check,
--   DROP COLUMN IF EXISTS refund_of, DROP COLUMN IF EXISTS to_main; ALTER TABLE scope_book_fills
--   DROP COLUMN IF EXISTS to_user. Rolling the image back also needs, as `postgres`, BEFORE the
--   older image starts: DELETE FROM _sqlx_migrations WHERE version = 76;
SET LOCAL lock_timeout = '3s';

ALTER TABLE scope_payouts
	ADD COLUMN IF NOT EXISTS refund_of UUID REFERENCES scope_charges (id),
	ADD COLUMN IF NOT EXISTS to_main   TEXT CHECK (to_main ~ '^(0|[1-9][0-9]*)$'),
	DROP CONSTRAINT IF EXISTS scope_payouts_refund_check,
	ADD CONSTRAINT scope_payouts_refund_check CHECK (
		(reason = 'refund') = (refund_of IS NOT NULL) AND (refund_of IS NULL) = (to_main IS NULL)
	);
-- What a charge's refunds gave back so far, read under the charge's lock.
CREATE INDEX IF NOT EXISTS scope_payouts_refund_idx ON scope_payouts (refund_of) WHERE refund_of IS NOT NULL;

ALTER TABLE scope_book_fills ADD COLUMN IF NOT EXISTS to_user UUID REFERENCES users (id);
CREATE INDEX IF NOT EXISTS scope_book_fills_to_user_idx ON scope_book_fills (to_user) WHERE to_user IS NOT NULL;
