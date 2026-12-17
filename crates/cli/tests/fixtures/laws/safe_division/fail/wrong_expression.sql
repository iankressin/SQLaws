-- @law safe_division()
SELECT score / NULLIF(games, score) AS rate FROM players;
