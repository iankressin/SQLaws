-- check: schema_opaque.toml => Violated
--   text: FAIL  unique(account_id)
--   text: v0
--   no text: "v0"
-- @law unique(account_id)
SELECT a.account_id, e.entry_id
FROM accounts a
LEFT JOIN entries e ON a.account_id = e.account_id
