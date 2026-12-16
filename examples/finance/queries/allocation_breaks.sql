-- @law at_most_once(executions, by = execution_id)
-- @law at_most_once(allocations -> allocation_count, by = execution_id)
WITH assigned AS (
    SELECT
        e.execution_id,
        e.order_id,
        e.filled_shares,
        COUNT(a.allocation_id) AS allocation_count,
        SUM(a.allocated_shares) AS allocated_shares
    FROM executions e
    LEFT JOIN allocations a ON a.execution_id = e.execution_id
    GROUP BY e.execution_id, e.order_id, e.filled_shares
)
SELECT execution_id, order_id, filled_shares, allocation_count, allocated_shares
FROM assigned
WHERE allocated_shares IS NULL OR allocated_shares <> filled_shares
ORDER BY order_id, execution_id;
