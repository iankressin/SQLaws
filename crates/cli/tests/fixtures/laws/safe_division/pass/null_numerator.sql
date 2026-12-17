-- @law safe_division()
SELECT score / games AS rate FROM players WHERE score IS NULL;
