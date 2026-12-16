-- check: schema_temporal.toml => Proven
-- @law unique(open_time)
SELECT token, open_time FROM int_binance_token_prices
WHERE token = 'BTC' AND open_time >= TIMESTAMPTZ '2026-11-01 00:00 America/Sao_Paulo'
