-- @law safe_division()
SELECT COUNT(score) * 100.0 / COUNT(player_id) AS scoring_pct
FROM players;
