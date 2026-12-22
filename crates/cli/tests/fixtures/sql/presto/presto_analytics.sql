-- check: presto.toml --bound 2 => Proven, Proven, Violated
--   counterexample 2: /inputs/sales.bids/rows = []
--   counterexample 2: column(/output, id) = column(/inputs/sales.offers, id)
--   counterexample 2: column(/output, bid_count) = [{"Int": 0}]
--   counterexample 2: column(/output, best_bid) = ["Null"]
-- @law unique(id)
-- @law not_null(bid_count)
-- @law not_null(best_bid)
SELECT o.id, COUNT(b.offer_id) AS bid_count, MAX(b.price) AS best_bid
FROM "STORE"."SALES"."OFFERS" o LEFT JOIN bids b ON o.id = b.offer_id
GROUP BY o.id
