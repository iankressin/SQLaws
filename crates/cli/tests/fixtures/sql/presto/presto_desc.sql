-- check: presto.toml --bound 2 => Proven
--   json: /files/0/results/0/outcome/Proven/bound = 2
-- check: presto_postgres.toml --bound 2 => Violated
--   counterexample 0: /inputs/sales.offers/rows/0/cells/1 != /inputs/sales.offers/rows/1/cells/1
--   counterexample 0: column(/output, price) = ["Null"]
-- @law same_as("presto_nulls_last.sql")
SELECT price FROM offers ORDER BY price DESC LIMIT 1
