-- @law returns(total integer)
WITH team_counts AS (
  SELECT COUNT(*) AS player_count FROM players GROUP BY team_id
)
SELECT SUM(player_count) AS total FROM team_counts
