-- @law returns(x text)
WITH s AS (SELECT score::text AS x FROM players) SELECT * FROM s
