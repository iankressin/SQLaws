-- check: presto.toml --bound 2 => Violated
--   counterexample 0: column(/inputs/sales.offers, amount) = [{"Numeric": "2.5"}, {"Numeric": "2.5"}]
--   counterexample 0: column(/output, amount) = column(/inputs/sales.offers, amount)
-- @law unique(amount)
SELECT amount FROM offers WHERE amount = 2.50
