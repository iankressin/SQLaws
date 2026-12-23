-- check: schema_numeric_unconstrained.toml => Violated
--   counterexample 0: len(/inputs/public.t/rows) = 2
--   counterexample 0: len(/output/rows) = 2
--   counterexample 0: /output/rows/0 = /output/rows/1
-- @law unique(x)
SELECT l.x, (SELECT COUNT(*) FROM t r WHERE r.x = l.x) AS n FROM t l
WHERE (SELECT COUNT(*) FROM t r WHERE r.x = l.x) = 2
