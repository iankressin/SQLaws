-- @law at_most_once(listed_tokens + raw_listed_tokens -> matched_count)
SELECT
  2 * (SELECT COUNT(*) FROM listed_tokens)
  + (SELECT COUNT(*) FROM raw_listed_tokens) AS matched_count
