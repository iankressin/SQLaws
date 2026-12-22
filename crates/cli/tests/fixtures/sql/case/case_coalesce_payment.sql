-- check: schema_case.toml => Proven, Proven, Violated
--   counterexample 2: len(/inputs/public.payments/rows) = 0
--   counterexample 2: column(/output, value) = ["Null"]
-- @law same_as("case_coalesce_nested.sql")
-- @law same_as("case_coalesce_expanded.sql")
-- @law not_null(value)
SELECT o.order_id, COALESCE(p.amount, NULLIF(o.unit_price, 0), NULL) AS value
FROM orders o LEFT JOIN payments p ON p.order_id = o.order_id
