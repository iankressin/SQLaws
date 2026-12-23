-- check: schema_scalar.toml => Proven, Proven
-- @law on_empty(zero)
-- @law returns(columns = 1)
WITH a AS (SELECT COALESCE(SUM(amount), 0) AS v FROM payments),
b AS (SELECT COALESCE(SUM(unit_price), 0) AS v FROM orders)
SELECT a.v + b.v AS total FROM a JOIN b ON TRUE
