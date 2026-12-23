-- @law same_as("under_three_per_team.pgsql")
WITH ranked AS (SELECT player_id, row_number() OVER (PARTITION BY team_id ORDER BY score, player_id) AS rn FROM players)
SELECT player_id FROM ranked WHERE rn <= 2;
