SELECT o.order_id, d.n FROM orders o JOIN (SELECT COUNT(*) AS n FROM payments) d ON d.n > 0
