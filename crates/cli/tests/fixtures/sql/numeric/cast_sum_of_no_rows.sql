-- check: schema_casts.toml => Proven, Violated, Proven
--   counterexample 1: /inputs/public.orders/rows = []
--   counterexample 1: /output/rows = [{"cells": ["Null"]}]
-- @law returns(n numeric)
-- @law not_null(n)
-- @law on_empty(null)
SELECT SUM(quantity)::numeric AS n FROM orders
