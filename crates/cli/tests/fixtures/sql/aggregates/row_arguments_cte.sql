-- check: nullable_orders.toml => Proven
-- @law returns(columns = 8)
WITH computed AS (
  SELECT quantity + 1 AS bumped, quantity - returned AS kept, -quantity AS negated,
    COALESCE(quantity, 0) AS filled, quantity + returned AS moved,
    COALESCE(unit_price, unit_price) AS price
  FROM orders
)
SELECT SUM(bumped) AS total, MAX(bumped) AS top, MAX(kept) AS most, MIN(negated) AS least,
  SUM(filled) AS filled, COUNT(moved) AS known, AVG(price) AS mean, COUNT(*) AS n
FROM computed
