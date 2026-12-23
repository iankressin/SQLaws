-- check: schema_placed_orders.toml --bound 2 => Proven, Violated
-- @law same_as("extract_year_ref.sql")
-- @law unique(placed_at)
SELECT order_id, placed_at FROM orders WHERE EXTRACT(year FROM placed_at) = 2026
