-- check: presto.toml --bound 2 => Proven
--   json: /files/0/results/0/outcome/Proven/bound = 2
-- check: presto_postgres.toml --bound 2 => Violated
--   counterexample 0: column(/inputs/sales.offers, amount) = [{"Numeric": "NaN"}]
--   counterexample 0: column(/output, amount) = [{"Numeric": "NaN"}]
-- @law finite(amount)
SELECT amount FROM offers
