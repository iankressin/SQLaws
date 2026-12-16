-- check: schema_text_order.toml => Proven
-- @law not_null(marker)
SELECT NULL AS marker FROM letters l JOIN letters m ON l.label < m.label
JOIN letters r ON m.label < r.label
WHERE l.label LIKE 'J%' AND m.label NOT LIKE 'J%' AND r.label LIKE 'J%'
