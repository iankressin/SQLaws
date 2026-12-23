-- check: schema_numeric.toml => Violated, Proven
--   counterexample 0: column(/output, price) = [{"Numeric": "99.9"}]
-- @law not_null(marker)
-- @law not_null(price)
SELECT NULL::int AS marker, amount::numeric(3,1) AS price FROM orders WHERE amount = 99.94
