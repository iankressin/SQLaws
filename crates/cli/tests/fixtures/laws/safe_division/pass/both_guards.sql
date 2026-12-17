-- @law safe_division()
SELECT score / NULLIF(games, 0) AS rate, games / NULLIF(score, 0) AS inverse FROM players;
