-- check: schema.toml => Violated
--   counterexample 0: /inputs/public.orders/rows = []
--   counterexample 0: /output/rows = [{"cells": ["Null"]}]
-- @law not_null(missing)
SELECT NULL AS missing FROM orders WHERE FALSE ORDER BY COUNT(*)
