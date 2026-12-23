-- check: division.toml => Violated
--   counterexample 0: /output/columns = []
--   counterexample 0: len(/output/rows) = 1
--   text: Query output (1 row)
-- @law preserves_count(orders)
SELECT SUM(quantity) / COUNT(*) AS mean FROM orders
