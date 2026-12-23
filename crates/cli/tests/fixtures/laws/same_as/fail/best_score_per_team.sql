-- @law same_as("unbeaten.pgsql")
SELECT DISTINCT ON (team_id) team_id, score FROM players WHERE score IS NOT NULL ORDER BY team_id, score DESC;
