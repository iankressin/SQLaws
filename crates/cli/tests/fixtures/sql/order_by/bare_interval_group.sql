-- check: schema_candles.toml => Proven, Proven, Proven
-- @law returns(token text, interval text)
-- @law unique(token, interval)
-- @law on_empty(no_rows)
SELECT token, interval FROM candles GROUP BY token, interval ORDER BY token
