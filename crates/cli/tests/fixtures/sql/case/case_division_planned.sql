-- check: schema_case.toml => Violated
--   json: len(/files/0/results/0/outcome/Violated/division/inputs/public.orders/rows) = 0
--   json: /files/0/results/0/outcome/Violated/division/operands/rows/0/cells = [{"Int": 1}, {"Int": 0}]
-- @law safe_division()
-- PostgreSQL computes 1 / 0 while it plans the query, so this fails even with no orders.
SELECT CASE WHEN quantity > 0 THEN 1 ELSE 1 / 0 END AS price FROM orders
