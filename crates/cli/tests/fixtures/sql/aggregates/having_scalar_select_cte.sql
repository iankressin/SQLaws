-- check: having.toml => Proven
-- @law returns(columns = 1)
WITH t AS (SELECT COUNT(*) AS n FROM orders)
SELECT (SELECT COUNT(*) FROM payments) AS paid FROM t WHERE n > 1
