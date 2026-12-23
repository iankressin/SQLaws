-- @law preserves_count(orders -> n, filtered = true)
SELECT COUNT(*) AS n, (SELECT COUNT(*) FROM payments) AS paid FROM orders WHERE quantity > 0
