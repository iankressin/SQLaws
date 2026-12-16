-- check: schema.toml --bound 2 => Proven, Proven
--   text: tests/fixtures/bound_override.sql
--   text: (bound: 2)
--   text: [proven up to 2 rows/table]
--   no text: (bound: 4)
-- @bound 4
-- @law unique(order_id)
-- @law not_null(order_id)
SELECT o.order_id, o.amount AS total_amount
FROM orders o
