-- @law returns(total numeric)
WITH team_counts AS (
  SELECT COUNT(*) AS player_count FROM players GROUP BY team_id
), largest_team AS (
  SELECT MAX(player_count) AS largest_count FROM team_counts
)
SELECT SUM(largest_count) AS total FROM largest_team
