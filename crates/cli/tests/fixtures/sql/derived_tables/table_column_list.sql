-- check: derived_tables.toml => Proven, Proven, Proven
-- @law returns(id integer, qty integer)
-- @law unique(id)
-- @law preserves_count(orders, by = (order_id -> id))
SELECT o.id, o.qty FROM orders AS o (id, cust, qty)
