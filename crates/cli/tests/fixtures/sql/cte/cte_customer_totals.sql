-- check: cte_customer_totals.toml => Proven, Proven
--   json: /files/0/bound = 3
-- @law preserves_sum(order_items.quantity -> units_ordered)
-- @law preserves_count(customers, by = customer_id)
WITH units AS (
    SELECT o.customer_id, SUM(i.quantity) AS units_ordered
    FROM order_items i
    JOIN orders o ON o.order_id = i.order_id
    GROUP BY o.customer_id
), paid AS (
    SELECT o.customer_id, SUM(p.amount) AS total_paid
    FROM payments p
    JOIN orders o ON o.order_id = p.order_id
    GROUP BY o.customer_id
)
SELECT c.customer_id,
       COALESCE(u.units_ordered, 0) AS units_ordered,
       COALESCE(pd.total_paid, 0) AS total_paid
FROM customers c
LEFT JOIN units u ON u.customer_id = c.customer_id
LEFT JOIN paid pd ON pd.customer_id = c.customer_id;
