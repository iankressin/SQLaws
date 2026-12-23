-- @law safe_division()
SELECT score % NULLIF(games, 0) AS left_over FROM players;
