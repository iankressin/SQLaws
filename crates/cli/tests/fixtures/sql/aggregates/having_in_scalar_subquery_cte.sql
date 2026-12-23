-- check: having.toml => Proven
-- @law returns(columns = 2)
WITH t AS (SELECT SUM(quantity) AS units, COUNT(*) AS n FROM orders),
kept AS (SELECT units FROM t WHERE n > 1)
SELECT o.order_id, kept.units FROM orders o LEFT JOIN kept ON TRUE
