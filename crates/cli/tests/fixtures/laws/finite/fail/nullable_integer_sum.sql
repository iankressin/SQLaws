-- @law finite(total)
SELECT transfer_id, SUM(payment_id) AS total FROM transfers GROUP BY transfer_id
