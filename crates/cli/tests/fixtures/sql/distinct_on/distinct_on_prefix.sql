-- @law returns(columns = 2)
SELECT DISTINCT ON (customer_id) customer_id, order_id FROM orders ORDER BY placed_at DESC, customer_id
