-- @law on_empty(zero)
SELECT COUNT(*) AS n FROM players GROUP BY team_id;
