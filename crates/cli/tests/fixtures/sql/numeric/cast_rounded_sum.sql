-- check: schema_casts.toml => Proven, Violated, Proven
--   counterexample 1: /inputs/public.orders/rows = []
--   counterexample 1: /output/rows = [{"cells": ["Null"]}]
-- @law returns(total numeric(12, 1))
-- @law not_null(total)
-- @law on_empty(null)
SELECT SUM(unit_price)::numeric(12,1) AS total FROM orders
