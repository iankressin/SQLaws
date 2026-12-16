-- check: schema_text_order.toml => Violated, Proven, Violated
--   counterexample 0: /output/rows = [{"cells": [{"Text": "as01"}, "Null"]}, {"cells": [{"Text": "as01"}, "Null"]}]
--   counterexample 2: len(/inputs/public.letters/rows) = 3
-- @law unique(label)
-- @law not_null(label)
-- @law preserves_count(letters, filtered = true)
SELECT label, NULL AS missing FROM letters WHERE label > 'a' AND label < 'b' ORDER BY missing, label LIMIT 2
