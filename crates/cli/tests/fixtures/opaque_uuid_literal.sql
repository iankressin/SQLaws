-- check: schema_opaque.toml => error: comparing an opaque column with a string literal
--   text: tests/fixtures/opaque_uuid_literal.sql
--   text: a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11
-- @law not_null(balance)
SELECT balance
FROM accounts
WHERE account_id = 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11'
  AND account_id = 'A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11'
