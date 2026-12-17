-- @law safe_division()
SELECT score / NULLIF(games, 1) AS rate FROM players;
