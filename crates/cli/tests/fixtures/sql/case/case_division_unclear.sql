-- @law safe_division()
SELECT CASE WHEN DATE '2026-01-01' < DATE '2025-01-01' THEN 1 / 0 END AS price FROM orders
