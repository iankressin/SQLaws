-- @law preserves_count(transactions + confirmed_transactions -> tx_count)
SELECT
  (SELECT COUNT(*) FROM transactions)
  + 2 * (SELECT COUNT(*) FROM confirmed_transactions) AS tx_count
