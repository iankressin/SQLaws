-- @law not_null(price)
SELECT price FROM offers
ORDER BY price DESC
LIMIT ?
