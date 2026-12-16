-- check: schema_text_order.toml => Proven, Violated
-- @law not_null(marker)
-- @law preserves_count(letters)
WITH biggest AS (
    SELECT DISTINCT label FROM letters ORDER BY label DESC NULLS LAST LIMIT 1
)
SELECT NULL AS marker FROM letters l JOIN biggest b
ON b.label < l.label OR (b.label IS NULL AND l.label IS NOT NULL)
