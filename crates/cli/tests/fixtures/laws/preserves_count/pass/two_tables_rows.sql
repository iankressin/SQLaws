-- @law preserves_count(transactions + confirmed_transactions)
SELECT hash FROM transactions
UNION ALL
SELECT hash FROM confirmed_transactions
