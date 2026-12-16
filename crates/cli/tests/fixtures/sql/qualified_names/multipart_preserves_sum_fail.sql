-- check: multipart_preserves_sum.toml => Violated
--   snapshot: multipart_preserves_sum_fail_text
--   json: /files/0/results/0/label/law = "preserves_sum"
--   json: /files/0/results/0/label/text = "preserves_sum(analytics.orders.amount -> total)"
--   json: /files/0/results/0/violation = "SUM(total) = NULL, SUM(analytics.orders.amount) = -1"
--   counterexample 0: keys(/inputs) = ["analytics.orders"]
-- @law preserves_sum(analytics.orders.amount -> total)
SELECT order_id, amount AS total FROM analytics.orders WHERE amount > 0
