-- @law same_as("missing.pgsql")
SELECT NULL::int AS missing FROM players WHERE score IS NULL
