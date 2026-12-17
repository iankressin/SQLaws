-- @law safe_division()
SELECT score / NULLIF(games, 0) AS rate, games / score AS inverse FROM players;
