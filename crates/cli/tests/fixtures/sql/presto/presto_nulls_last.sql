-- check: presto.toml --bound 2 => Violated
--   counterexample 0: column(/inputs/sales.offers, price) = ["Null"]
--   counterexample 0: column(/output, price) = ["Null"]
-- @law not_null(price)
SELECT price FROM offers ORDER BY price DESC NULLS LAST LIMIT 1
