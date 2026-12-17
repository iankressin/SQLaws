-- @law deterministic()
SELECT team_id FROM players ORDER BY score DESC NULLS LAST LIMIT 2;
