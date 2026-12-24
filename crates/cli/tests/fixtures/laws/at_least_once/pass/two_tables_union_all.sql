-- @law at_least_once(listed_tokens + candles)
SELECT symbol FROM listed_tokens
UNION ALL
SELECT t.symbol FROM candles t LEFT JOIN covered_candles c ON c.symbol = t.symbol
