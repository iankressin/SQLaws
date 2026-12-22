-- @law finite(total)
SELECT COALESCE(SUM(payment_id), 0) AS total FROM transfers
