-- @law no_overlap(open_time, close_time, behind = total)
SELECT COUNT(*) AS total FROM candles c JOIN tags t ON c.token = t.token WHERE c.token = 'BTC' AND c.interval = 60
