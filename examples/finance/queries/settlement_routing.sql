-- @law preserves_count(allocations, by = allocation_id, filtered = true)
-- @law preserves_sum(allocations.net_cash -> net_cash,
--     by = (account_id, settlement_currency), filtered = true)
SELECT
    a.allocation_id,
    a.account_id,
    a.settlement_date,
    a.settlement_currency,
    a.net_cash,
    i.instruction_id,
    i.custodian_code
FROM allocations a
LEFT JOIN settlement_instructions i
    ON i.account_id = a.account_id
   AND i.settlement_currency = a.settlement_currency
   AND a.settlement_date >= i.valid_from
   AND a.settlement_date < i.valid_until
WHERE a.affirmed_at IS NOT NULL
  AND a.settlement_date = DATE '2026-04-16'
ORDER BY i.instruction_id NULLS FIRST, a.allocation_id;
