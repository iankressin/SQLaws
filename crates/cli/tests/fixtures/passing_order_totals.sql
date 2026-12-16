-- check: schema.toml => Proven, Proven, Proven
--   text: tests/fixtures/passing_order_totals.sql
--   text: (bound: 3)
--   text: PASS
--   text: [proven up to 3 rows/table]
--   snapshot: single_file_pass_text
-- check: invalid_schema_legacy_laws.toml => error: laws
--   text: tests/fixtures/invalid_schema_legacy_laws.toml
--   snapshot: invalid_schema_legacy_laws_stderr
-- check: schema_axiom_unknown_kind.toml => error: unknown variant `uniq`
--   text: tests/fixtures/schema_axiom_unknown_kind.toml
--   snapshot: axiom_unknown_kind_stderr
-- check: schema_axiom_unknown_field.toml => error: unknown field `extra_axiom_key`
--   text: tests/fixtures/schema_axiom_unknown_field.toml
--   snapshot: axiom_unknown_field_stderr
-- @law unique(order_id)
-- @law not_null(order_id)
-- @law preserves_sum(orders.amount -> total_amount)
SELECT order_id, amount AS total_amount
FROM orders
