-- @law preserves_count(claims, by = claim_id)
-- @law preserves_count(claim_lines -> line_count, by = claim_id)
-- @law preserves_count(claim_payments -> payment_count, by = claim_id)
-- @law preserves_sum(claim_lines.billed_amount -> billed_total, by = claim_id)
-- @law preserves_sum(claim_payments.paid_amount -> paid_total, by = claim_id)
WITH charges AS (
    SELECT claim_id, COUNT(*) AS line_count, SUM(billed_amount) AS billed_total
    FROM claim_lines
    GROUP BY claim_id
),
payments AS (
    SELECT
        claim_id,
        COUNT(*) AS payment_count,
        SUM(paid_amount) AS paid_total,
        MAX(posted_at) AS last_payment_at
    FROM claim_payments
    GROUP BY claim_id
)
SELECT
    c.claim_id,
    c.encounter_id,
    c.payer_code,
    c.payer_claim_number,
    c.submitted_at,
    charges.line_count,
    charges.billed_total,
    payments.payment_count,
    payments.paid_total,
    payments.last_payment_at
FROM claims c
LEFT JOIN charges ON charges.claim_id = c.claim_id
LEFT JOIN payments ON payments.claim_id = c.claim_id
ORDER BY c.claim_id;
