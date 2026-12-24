-- @law preserves_count(transactions -> tx_count, by = block_hash, kept_groups = true)
SELECT block_hash, COUNT(DISTINCT status) AS tx_count FROM transactions GROUP BY block_hash ORDER BY tx_count DESC LIMIT 2
