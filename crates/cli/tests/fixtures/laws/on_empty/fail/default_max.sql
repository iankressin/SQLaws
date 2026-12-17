-- @law on_empty(null)
SELECT COALESCE(MAX(score), 0) AS best FROM players;
