-- @law safe_division()
SELECT score::numeric / NULLIF(amount, 0) AS rate FROM players;
