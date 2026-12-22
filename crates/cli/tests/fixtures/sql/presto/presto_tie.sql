-- check: presto.toml --bound 2 => Violated
--   counterexample 0: /inputs/sales.offers/rows/0/cells/2 = /inputs/sales.offers/rows/1/cells/2
--   counterexample 0: /inputs/sales.offers/rows/0/cells/0 != /inputs/sales.offers/rows/1/cells/0
--   counterexample 0: len(/output/rows) = 1
-- @law deterministic()
SELECT id FROM offers ORDER BY amount DESC LIMIT 1
