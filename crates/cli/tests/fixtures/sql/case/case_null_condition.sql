-- check: schema_case.toml => Proven, Violated
--   counterexample 1: len(/inputs/public.payments/rows) = 0
--   counterexample 1: column(/output, state) = [{"Text": "unpaid"}, {"Text": "unpaid"}]
-- @law not_null(state)
-- @law unique(state)
-- An order without a payment has a NULL amount. `p.amount > 0` is NULL, so the next branch runs.
SELECT CASE WHEN p.amount > 0 THEN 'paid' WHEN o.quantity = o.quantity THEN 'unpaid' END AS state
FROM orders o LEFT JOIN payments p ON p.order_id = o.order_id WHERE p.payment_id IS NULL
