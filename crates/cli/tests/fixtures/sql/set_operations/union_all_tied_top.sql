-- check: schema_set_operations.toml => Violated
--   counterexample 0: len(/output/rows) = 1
-- @law deterministic()
SELECT payment_id AS id, amount FROM payments
UNION ALL
SELECT order_id, unit_price FROM orders
ORDER BY amount DESC
LIMIT 1
