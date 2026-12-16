-- check: schema_text_order.toml => Violated, Violated
--   counterexample 0: column(/inputs/public.letters, label) = [{"Text": "\u212a"}, {"Text": "k"}, {"Text": "K"}]
-- @law not_null(marker)
-- @law preserves_count(letters)
SELECT NULL AS marker
FROM letters a JOIN letters b ON a.label < b.label
JOIN letters c ON b.label < c.label
WHERE a.label ILIKE 'k' AND b.label ILIKE 'k' AND c.label ILIKE 'k'
