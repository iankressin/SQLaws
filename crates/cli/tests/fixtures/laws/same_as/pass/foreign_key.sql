-- @law same_as("teams.pgsql")
SELECT t.team_id
FROM players p JOIN teams t ON t.team_id = p.team_id
