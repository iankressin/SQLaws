-- @law safe_division()
SELECT 100.0 * COUNT(*) FILTER (WHERE score > 0) / COUNT(*) AS positive_pct
FROM players;
