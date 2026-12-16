-- check: schema_numeric.toml => Proven
-- @law not_null(marker)
WITH means AS (
  SELECT order_id, fee_rate, AVG(order_id) AS mean_id, AVG(fee_rate) AS mean_rate
  FROM orders GROUP BY order_id, fee_rate
)
SELECT NULL AS marker FROM means
WHERE mean_id <> order_id OR mean_id IS NULL OR mean_rate <> fee_rate
   OR (mean_rate IS NULL AND fee_rate IS NOT NULL)
   OR (mean_rate IS NOT NULL AND fee_rate IS NULL)
