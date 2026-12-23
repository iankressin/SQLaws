-- check: schema_case.toml => Violated
--   json: column(/files/0/results/0/outcome/Violated/division/inputs/public.orders, quantity) = [{"Int": 0}]
--   json: /files/0/results/0/outcome/Violated/division/operands/columns = ["numerator", "denominator"]
--   json: column(/files/0/results/0/outcome/Violated/division/operands, denominator) = [{"Int": 0}]
-- @law safe_division()
SELECT CASE WHEN quantity >= 0 THEN unit_price / quantity END AS price FROM orders
