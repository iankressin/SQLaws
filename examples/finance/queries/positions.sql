-- @law unique(account_id, listing_id)
-- @law preserves_count(position_entries -> entry_count, by = (account_id, listing_id))
-- @law preserves_sum(position_entries.share_change -> shares_held, by = (account_id, listing_id))
SELECT
    p.account_id,
    l.listing_id,
    l.exchange,
    l.symbol,
    COUNT(*) AS entry_count,
    COUNT(p.settlement_id) AS settlement_count,
    SUM(p.share_change) AS shares_held,
    MAX(p.posted_at) AS last_posted_at
FROM position_entries p
JOIN listings l ON l.listing_id = p.listing_id
GROUP BY p.account_id, l.listing_id, l.exchange, l.symbol
ORDER BY p.account_id, l.listing_id;
