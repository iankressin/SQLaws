-- @law no_overlap(open_time, close_time, behind = total)
WITH btc AS (SELECT COUNT(*) AS n FROM candles WHERE token = 'BTC' AND interval = 60), eth AS (SELECT COUNT(*) AS n FROM candles WHERE token = 'ETH' AND interval = 60)
SELECT btc.n + eth.n AS total FROM btc JOIN eth ON TRUE
