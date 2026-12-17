-- @law safe_division()
SELECT score / NULLIF(games, 0) AS rate FROM players;
