-- @law same_as("inverse.pgsql")
SELECT score / NULLIF(player_id, 0) AS rate FROM players
