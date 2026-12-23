-- check: schema_set_operations.toml => Proven
-- @law returns(columns = 1)
WITH p AS (SELECT COUNT(*) AS n FROM payments),
     r AS (SELECT COUNT(*) AS n FROM refunds)
SELECT p.n + r.n AS n FROM p JOIN r ON TRUE
