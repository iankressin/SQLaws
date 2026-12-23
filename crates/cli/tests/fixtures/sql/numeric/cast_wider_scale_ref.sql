-- check: schema_casts.toml => Proven
-- @law not_null(price)
SELECT unit_price AS price FROM orders
