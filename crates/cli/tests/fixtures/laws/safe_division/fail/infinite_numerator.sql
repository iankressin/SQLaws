-- @law safe_division()
SELECT amount / games AS rate FROM players WHERE amount = 'Infinity'::numeric;
