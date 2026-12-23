SELECT order_id, (SELECT COUNT(*) FROM stores s WHERE s.store_id = j.order_id) AS n
FROM (
  SELECT COALESCE(o.order_id, p.order_id) AS order_id
  FROM orders o FULL JOIN payments p ON o.order_id = p.order_id
) j
WHERE order_id > (SELECT MIN(store_id) FROM stores)
