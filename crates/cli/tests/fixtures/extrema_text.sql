-- check: schema_text_order.toml => Violated
--   counterexample 0: column(/inputs/public.letters, label) = [{"Text": "as01"}, {"Text": "a"}, {"Text": "b"}]
-- @law not_null(marker)
WITH span AS (
  SELECT MIN(label) AS lo, MAX(label) AS hi, COUNT(DISTINCT label) AS n
  FROM letters
)
SELECT NULL AS marker FROM span WHERE lo = 'a' AND hi = 'b' AND n = 3
