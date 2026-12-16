-- check: schema_numeric.toml => Violated
--   text: Input table: public.orders (0 rows)
--   no text: public.payments
-- check: schema_numeric_invalid_typmod.toml => error: NUMERIC precision 0 must be between 1 and 1000
--   text: tests/fixtures/schema_numeric_invalid_typmod.toml
--   snapshot: numeric_invalid_typmod_stderr
-- @law not_null(total)
SELECT SUM(o.amount) AS total
FROM orders o
