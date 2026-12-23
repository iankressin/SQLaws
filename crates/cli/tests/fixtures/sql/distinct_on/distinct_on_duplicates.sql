-- check: distinct_on_nullable.toml => Proven, Violated
--   counterexample 1: len(/output/rows) = 2
--   counterexample 1: /output/rows/0 = /output/rows/1
-- @law deterministic()
-- @law unique(visitor_id, page, seen)
WITH ranked AS (
  SELECT visitor_id, page, seen, row_number() OVER (PARTITION BY visitor_id ORDER BY seen DESC, page) AS rn
  FROM visits
)
SELECT visitor_id, page, seen FROM ranked WHERE rn <= 2
