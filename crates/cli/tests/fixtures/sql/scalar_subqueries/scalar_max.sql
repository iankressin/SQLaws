-- check: schema_numeric_unconstrained.toml => Violated, Proven
--   counterexample 0: len(/output/rows) = 2
--   counterexample 0: /output/rows/0 = /output/rows/1
-- @law unique(c0)
-- @law not_null(c0)
WITH names AS (SELECT y AS c0 FROM t)
SELECT c0 FROM names AS __sqlws_inner
WHERE c0 = (SELECT MAX(y) AS c0 FROM t)
