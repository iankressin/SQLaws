-- check: schema_case.toml => Proven, Violated
--   counterexample 1: len(/inputs/public.payments/rows) = 0
--   counterexample 1: column(/output, state) = [{"Text": "ne"}, {"Text": "ne"}]
-- @law not_null(state)
-- @law unique(state)
-- A NULL operand equals no WHEN value, not even NULL, so an order without a payment reaches ELSE.
SELECT CASE p.payment_id WHEN NULL THEN NULL ELSE 'ne' END AS state
FROM orders o LEFT JOIN payments p ON p.order_id = o.order_id WHERE p.payment_id IS NULL
