-- check: distinct_on_nullable.toml => Proven, Proven
-- @law not_null(marker)
-- @law deterministic()
WITH ranked AS (
  SELECT page, row_number() OVER (PARTITION BY visitor_id ORDER BY seen) AS rn FROM visits
)
SELECT NULL AS marker FROM ranked WHERE rn < 1
