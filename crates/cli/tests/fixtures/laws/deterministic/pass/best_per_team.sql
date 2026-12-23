-- @law deterministic()
SELECT DISTINCT ON (team_id) team_id, player_id FROM players ORDER BY team_id, score DESC NULLS LAST, player_id;
