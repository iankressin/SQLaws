-- check: division.toml => Violated, Proven
--   text: division by zero in 12 / quantity
-- @law safe_division()
-- @law unique(order_id)
WITH shares AS (SELECT order_id, 12 / quantity AS share FROM orders),
     halves AS (SELECT order_id, share / 2 AS half FROM shares)
SELECT a.order_id, a.half, b.half AS other_half
FROM halves a JOIN halves b ON a.order_id = b.order_id
