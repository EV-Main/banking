-- 0074: TON destinations are keyed by their raw `wc:hash` form in the withdrawal address book
-- (banking#570), so every friendly spelling of an account (bounceable or not, standard or
-- url-safe base64) is one entry and one hold. Data only: the entries 0068 and the application
-- wrote under the spelling as given are rewritten, and spellings of one account merge into the
-- earliest first_seen_at and release_at.
--
-- REVERSIBILITY: none needed. An older binary keys TON as written, so an account the book now
-- knows by its raw form looks new to it and is held again — never released early.
SET LOCAL lock_timeout = '3s';

CREATE TEMP TABLE ton_book ON COMMIT DROP AS
SELECT user_id, network,
       CASE WHEN address LIKE '%:%' THEN lower(address)
            ELSE (CASE get_byte(raw, 1) WHEN 255 THEN '-1' ELSE get_byte(raw, 1)::TEXT END) || ':' || encode(substring(raw FROM 3 FOR 32), 'hex')
       END AS address,
       MIN(first_seen_at) AS first_seen_at,
       MIN(release_at) AS release_at
FROM (SELECT *, decode(translate(address, '-_', '+/'), 'base64') AS raw FROM withdrawal_addresses WHERE network = 'ton' AND address NOT LIKE '%:%'
      UNION ALL
      SELECT *, NULL FROM withdrawal_addresses WHERE network = 'ton' AND address LIKE '%:%') b
GROUP BY 1, 2, 3;

DELETE FROM withdrawal_addresses WHERE network = 'ton';
INSERT INTO withdrawal_addresses (user_id, network, address, first_seen_at, release_at) SELECT user_id, network, address, first_seen_at, release_at FROM ton_book;
