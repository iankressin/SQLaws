-- check: schema.toml => error: law directive
SELECT o.order_id, o.amount AS total_amount
FROM orders o
