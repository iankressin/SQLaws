-- check: schema_text_order.toml => Violated, Proven, Violated
--   counterexample 0: /output/rows = [{"cells": [{"Text": "A\u0001"}]}, {"cells": [{"Text": "A\u0001"}]}]
-- @law unique(label)
-- @law not_null(label)
-- @law preserves_count(letters, filtered = true)
SELECT label FROM letters WHERE label LIKE 'A_%' ORDER BY label LIMIT 2
