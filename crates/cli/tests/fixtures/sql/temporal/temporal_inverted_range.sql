-- @law unique(open_time)
SELECT token, open_time
FROM int_binance_token_prices
WHERE token = 'BTC' AND open_time <@ tstzrange('2026-11-08+00', '2026-11-01+00')
