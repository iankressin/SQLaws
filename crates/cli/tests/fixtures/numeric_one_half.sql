-- check: schema_numeric_unconstrained.toml => Violated
--   counterexample 0: /inputs/public.t/columns/0 = "x"
--   counterexample 0: len(/inputs/public.t/rows) = 1
--   counterexample 0: /inputs/public.t/rows/0/cells/0/Numeric = "0.5"
-- @law not_null(y)
-- A finite PostgreSQL numeric is a terminating decimal, so no x has x + x + x = 1, while 0.5 + 0.5 = 1.
SELECT y FROM t WHERE x + x = 1
