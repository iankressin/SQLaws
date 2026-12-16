-- check: schema_opaque.toml => Proven, Proven
--   text: PASS  unique(entry_id)
--   text: PASS  not_null(account_id)
-- @law unique(entry_id)
-- @law not_null(account_id)
SELECT e.entry_id, a.account_id
FROM entries e
INNER JOIN accounts a ON e.account_id = a.account_id
