-- check: schema_placed_orders.toml => Violated, Proven
-- @law unique(ordered, paid, due)
-- @law on_empty(no_rows)
SELECT date_trunc('month', o.placed_at) AS ordered,
  date_trunc('quarter', p.paid_at) AS paid,
  o.placed_at + INTERVAL '1 month' AS due
FROM orders o JOIN payments p ON p.order_id = o.order_id
