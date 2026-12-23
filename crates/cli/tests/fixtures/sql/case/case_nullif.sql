-- check: schema_case.toml => Proven, Proven, Proven, Violated
--   counterexample 3: column(/inputs/public.orders, quantity) = [{"Int": 0}]
--   counterexample 3: column(/output, q) = ["Null"]
-- @law returns(columns = 1)
-- @law same_as("case_nullif_expanded.sql")
-- @law same_as("case_nullif_inverted.sql")
-- @law not_null(q)
SELECT NULLIF(quantity, 0) AS q FROM orders
