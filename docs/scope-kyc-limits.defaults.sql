-- PROPOSED DEFAULTS, NOT CONFIRMED BY THE OWNER. Nothing applies this file on its own.
--
-- An operator runs it by hand once the owner confirms the numbers, on the database host that
-- serves production, after migration 0077 (docs/RUNBOOK-scope-policy.md, "Raise the limits for
-- higher KYC levels"). First read what level 1 has now:
--   SELECT scope, min_kyc_level, max_per_move, max_moved_in_24h FROM scope_policies;
-- Do NOT run the file if `invest` or `sa` has NULL there (no limit) or more than the level 2
-- values below: level 2 would then get less than level 1. Then run:
--   sudo -u postgres psql banking -v ON_ERROR_STOP=1 -f scope-kyc-limits.defaults.sql
--
--   KYC level | per move | per rolling 24 h
--   0         | cannot move: `invest` and `sa` have min_kyc_level = 1
--   1         |    1,000 |    5,000   today's numbers, in `scope_policies`; not written here
--   2         |    5,000 |   25,000   proposed
--   3         |   25,000 |  100,000   proposed
--
-- USDT in 18-decimal base units. A row that is already there is left as it is, so a second run
-- changes nothing.
BEGIN;
INSERT INTO scope_kyc_limits (scope, kyc_level, max_per_move, max_moved_in_24h)
SELECT s.id, l.kyc_level, l.max_per_move, l.max_moved_in_24h
  FROM scopes s
 CROSS JOIN (VALUES
	(2, '5000000000000000000000', '25000000000000000000000'),
	(3, '25000000000000000000000', '100000000000000000000000')
 ) AS l (kyc_level, max_per_move, max_moved_in_24h)
 WHERE s.id IN ('invest', 'sa')
ON CONFLICT (scope, kyc_level) DO NOTHING;
COMMIT;
