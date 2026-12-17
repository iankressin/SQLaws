-- @law on_empty(zero)
SELECT COUNT(*) AS n FROM players WHERE score IS NOT NULL;
