-- check: schema.toml => Violated
-- @law not_null(marker)
SELECT NULL AS marker FROM orders a
WHERE a.amount <= 5 AND EXISTS (SELECT 1 FROM orders a WHERE a.amount > 5)
