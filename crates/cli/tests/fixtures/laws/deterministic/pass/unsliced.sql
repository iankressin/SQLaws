-- @law deterministic()
SELECT team_id, score FROM players ORDER BY score DESC NULLS LAST;
