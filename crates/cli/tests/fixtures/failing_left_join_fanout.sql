-- check: schema.toml => Violated, Violated
-- check: schema.toml tests/fixtures/passing_order_totals.sql => Proven, Proven, Proven, Violated, Violated
--   json: /schema = "tests/fixtures/schema.toml"
--   json: len(/files) = 2
--   json: len(/files/0/results) = 3
--   json: /files/0/query = "tests/fixtures/passing_order_totals.sql"
--   json: /files/1/query = "tests/fixtures/failing_left_join_fanout.sql"
--   json: /files/0/bound = 3
--   json: /files/1/bound = 3
--   text: tests/fixtures/passing_order_totals.sql
--   text: tests/fixtures/failing_left_join_fanout.sql
--   text: PASS
--   text: Input table: public.orders
--   text: Input table: public.payments
--   text: Query output
--   snapshot: multi_file_mixed_text
-- @law unique(order_id)
-- @law preserves_sum(orders.amount -> total_amount)
SELECT o.order_id, o.amount AS total_amount
FROM orders o
LEFT JOIN payments p ON o.order_id = p.order_id
