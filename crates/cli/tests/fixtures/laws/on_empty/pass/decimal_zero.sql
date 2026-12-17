-- @law on_empty(zero)
SELECT COALESCE(AVG(score), 0.0) AS mean_score FROM players;
