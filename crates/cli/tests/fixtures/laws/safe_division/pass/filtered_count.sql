-- @law safe_division()
SELECT COUNT(score) FILTER (WHERE games > 0) * 100.0 / NULLIF(COUNT(*), 0) AS played_pct
FROM players;
