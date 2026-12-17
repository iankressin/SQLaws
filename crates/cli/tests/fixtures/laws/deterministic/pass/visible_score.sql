-- @law deterministic()
SELECT score FROM players ORDER BY score DESC NULLS LAST LIMIT 1;
