-- @law safe_division()
SELECT score / 0 AS result FROM players WHERE FALSE;
