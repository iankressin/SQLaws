-- @law at_least_once(candles -> row_count, by = symbol, kept_groups = true)
SELECT symbol, COUNT(DISTINCT close) AS row_count FROM candles GROUP BY symbol ORDER BY row_count DESC LIMIT 2
