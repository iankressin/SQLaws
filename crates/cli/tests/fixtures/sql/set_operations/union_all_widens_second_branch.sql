-- check: schema_set_operations.toml => Proven, Violated
--   counterexample 1: len(/output/rows) = 2
-- @law returns(unit_price numeric)
-- @law unique(unit_price)
SELECT unit_price FROM orders UNION ALL SELECT quantity FROM orders
