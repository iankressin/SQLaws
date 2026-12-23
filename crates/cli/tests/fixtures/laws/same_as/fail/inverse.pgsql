SELECT player_id / NULLIF(score, 0) AS rate FROM players
