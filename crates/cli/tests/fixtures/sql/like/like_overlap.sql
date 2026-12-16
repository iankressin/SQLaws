-- check: schema_text_order.toml => Proven, Violated
-- @law not_null(marker)
-- @law preserves_count(letters)
SELECT NULL AS marker FROM letters
WHERE (label LIKE 'ab%' AND label NOT LIKE 'a%')
   OR (label ILIKE '%x%' AND label NOT ILIKE '%y%' AND label = 'Xy')
   OR (label IS NULL AND label NOT LIKE '%')
