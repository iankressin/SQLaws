-- check: schema.toml => Violated, Violated, Proven
-- @law not_null(lowest)
-- @law not_null(highest)
-- @law not_null(n)
SELECT MIN(amount) AS lowest, MAX(amount) AS highest, COUNT(*) AS n
FROM orders WHERE amount <> amount
