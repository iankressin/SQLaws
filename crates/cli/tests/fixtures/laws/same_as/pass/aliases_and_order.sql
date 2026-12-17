-- @law same_as("eligible.pgsql")
SELECT player_id AS id, nickname AS handle
FROM players WHERE team_id IN (1) ORDER BY player_id DESC
