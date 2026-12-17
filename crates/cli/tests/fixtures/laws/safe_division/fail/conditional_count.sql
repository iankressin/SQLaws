-- @law safe_division()
SELECT 100.0 * COUNT(DISTINCT CASE WHEN games > 0 THEN score END) / COUNT(DISTINCT score) AS share
FROM players;
