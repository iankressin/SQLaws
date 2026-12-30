-- check: schema.toml => error: query must declare at least one law directive
--   text: `-- @law unique(order_id)`
--   text: `safe_division`
--   text: has not checked the SQL
-- @bound 2
SELECT o.order_id, o.amount AS total_amount
FROM orders o
