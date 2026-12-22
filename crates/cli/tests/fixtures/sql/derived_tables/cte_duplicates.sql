-- check: derived_tables.toml => Violated
-- @law unique(buyer)
WITH o (buyer) AS (SELECT customer_id FROM orders) SELECT buyer FROM o
