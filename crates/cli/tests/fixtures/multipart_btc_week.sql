-- check: multipart_analytics_prices.toml => Proven, Proven
--   text: PASS  unique(open_time)  [proven up to 3 rows/table]
--   text: PASS  not_null(open_time)  [proven up to 3 rows/table]
-- check: multipart_analytics_prices.toml with axioms = [] => Violated, Proven
--   text: FAIL  unique(open_time)
--   text: PASS  not_null(open_time)
--   text: Input table: analytics.int_binance_token_prices
--   counterexample 0: keys(/inputs) = ["analytics.int_binance_token_prices"]
--   counterexample 0: column(/output, token) = [{"Text": "BTC"}, {"Text": "BTC"}]
--   counterexample 0: column(/output, open_time) = [{"TimestampTz": "2026-11-01 00:00:00+00"}, {"TimestampTz": "2026-11-01 00:00:00+00"}]
-- @law unique(open_time)
-- @law not_null(open_time)
SELECT token, open_time, close_time, open, high, low, close
FROM analytics.int_binance_token_prices
WHERE token = 'BTC'
  AND open_time <@ tstzrange('2026-11-01+00', '2026-11-08+00')
