-- check: schema_text_order.toml => Proven, Violated
-- @law not_null(label)
-- @law preserves_count(letters, filtered = true)
SELECT label FROM letters
WHERE label ILIKE '%a%' AND label ILIKE '%b%' AND label NOT ILIKE '%ab%'
ORDER BY label LIMIT 1
