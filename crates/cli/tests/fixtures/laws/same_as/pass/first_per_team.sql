-- @law same_as("best_per_team.pgsql")
WITH ranked AS (SELECT team_id, player_id, row_number() OVER (PARTITION BY team_id ORDER BY score DESC NULLS LAST, player_id) AS rn FROM players)
SELECT team_id, player_id FROM ranked WHERE rn = 1;
