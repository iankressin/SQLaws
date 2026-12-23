-- @law safe_division()
WITH totals AS (
  SELECT team_id, SUM(score) AS score, SUM(games) AS games FROM players GROUP BY team_id
)
SELECT team_id, score / NULLIF(games, 0) AS rate FROM totals;
