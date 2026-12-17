-- @law same_as("eligible.pgsql")
SELECT player_id, COALESCE(nickname, 'unknown') AS nickname
FROM players WHERE team_id = 1
