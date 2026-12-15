-- @law unique(label)
-- @law not_null(label)
-- @law preserves_count(letters, filtered = true)
SELECT label, NULL AS missing FROM letters WHERE label > 'a' AND label < 'b' ORDER BY missing, label LIMIT 2
