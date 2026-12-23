-- @law at_most_once(listed_tokens + raw_listed_tokens)
SELECT symbol FROM listed_tokens
UNION
SELECT symbol FROM raw_listed_tokens
