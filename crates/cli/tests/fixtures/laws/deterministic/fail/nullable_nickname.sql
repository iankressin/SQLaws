-- @law deterministic()
SELECT nickname FROM players ORDER BY score DESC NULLS LAST LIMIT 1;
