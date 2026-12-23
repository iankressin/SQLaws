-- @law at_least_once(listed_tokens + candles)
SELECT symbol FROM listed_tokens
UNION
SELECT symbol FROM candles
