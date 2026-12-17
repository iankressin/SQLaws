-- @law on_empty(zero)
SELECT COALESCE(SUM(score), 0) AS total FROM players;
