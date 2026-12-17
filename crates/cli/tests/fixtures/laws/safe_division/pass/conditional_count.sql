-- @law safe_division()
SELECT 100.0 * COUNT(CASE WHEN score > 0 THEN player_id END) / COUNT(player_id) AS share
FROM players GROUP BY team_id;
