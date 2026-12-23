-- check: distinct_on.toml => Proven, Proven, Proven, Proven
-- check: distinct_on.toml --bound 1 => error: --bound 2
-- @law returns(columns = 2)
-- @law unique(customer_id)
-- @law deterministic()
-- @law on_empty(no_rows)
SELECT DISTINCT ON (customer_id) customer_id, order_id FROM orders ORDER BY customer_id, placed_at DESC, order_id
