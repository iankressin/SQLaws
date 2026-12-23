-- check: distinct_on.toml => Proven, Proven, Proven, Proven, Proven
-- @law returns(columns = 2)
-- @law unique(customer_id)
-- @law deterministic()
-- @law on_empty(no_rows)
-- @law same_as("distinct_on_latest.sql")
WITH r AS (SELECT customer_id, order_id, row_number() OVER (PARTITION BY customer_id ORDER BY placed_at DESC, order_id) AS rn FROM orders) SELECT customer_id, order_id FROM r WHERE rn = 1
