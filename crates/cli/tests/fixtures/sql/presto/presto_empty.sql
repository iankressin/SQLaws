-- check: presto.toml --bound 2 => Violated, Proven
--   counterexample 0: /inputs/sales.offers/rows = []
--   counterexample 0: /output/rows = [{"cells": [{"Int": 0}, "Null", "Null"]}]
-- @law not_null(hi)
-- @law not_null(n)
SELECT COUNT(*) AS n, MIN(price) AS lo, MAX(amount) AS hi FROM offers
