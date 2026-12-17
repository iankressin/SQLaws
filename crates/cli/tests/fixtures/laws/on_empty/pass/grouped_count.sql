-- @law on_empty(no_rows)
SELECT team_id, COUNT(*) AS n FROM players GROUP BY team_id;
