-- check: multipart_dotted_names.toml => Violated
--   text: Input table: "a.b".c
--   text: Input table: a."b.c"
--   counterexample 0: keys(/inputs) = ["\"a.b\".c", "a.\"b.c\""]
-- @law unique(left_id)
SELECT l.id AS left_id, r.id AS right_id
FROM "a.b".c l LEFT JOIN a."b.c" r ON l.id = r.id
