-- check: schema_scalar.toml => Proven, Proven, Proven
-- @law preserves_sum(payments.amount -> n, by = order_id)
-- @law not_null(n)
-- @law returns(columns = 2)
SELECT o.order_id,
  (SELECT COALESCE(SUM(p.amount), 0) FROM payments p WHERE p.order_id = o.order_id) AS n
FROM orders o
