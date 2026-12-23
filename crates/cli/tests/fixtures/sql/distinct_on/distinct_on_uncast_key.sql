-- check: distinct_on.toml => Proven
-- @law deterministic()
SELECT DISTINCT ON (unit_price) unit_price::int AS whole, order_id
FROM orders
ORDER BY unit_price, order_id
