#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
script="$here/../introspect.sql"
sqlws_bin="${SQLWS:-sqlws}"
numeric="${SQLWS_NUMERIC:-1}"
opaque="${SQLWS_OPAQUE:-1}"
unset PGTZ PGDATESTYLE PGOPTIONS
images=("$@")
if [[ ${#images[@]} -eq 0 ]]; then
  images=(postgres:14-alpine postgres:16 postgres:18)
fi

failures=0
fail() { echo "  FAIL $1"; failures=$((failures + 1)); }
pass() { echo "  ok   $1"; }

without_numeric() {
  local out="${1%.toml}.pre-numeric.toml"
  sed -E 's/type = "numeric[^"]*"/type = "text"/' "$1" >"$out"
  echo "$out"
}

without_opaque() {
  local out="${1%.toml}.pre-opaque.toml"
  sed -E '/^opaque_nulls =/d;s/type = "opaque"/type = "text"/' "$1" >"$out"
  echo "$out"
}

expect_exit() {
  local label="$1" expected="$2" schema="$3" query="$4" actual=0
  if [[ $numeric == 0 ]]; then schema="$(without_numeric "$schema")"; fi
  if [[ $opaque == 0 ]]; then schema="$(without_opaque "$schema")"; fi
  "$sqlws_bin" check --schema "$schema" "$query" >/dev/null 2>&1 || actual=$?
  if [[ $actual -eq $expected ]]; then pass "$label"; else fail "$label: sqlws exit $actual, expected $expected"; fi
}

law_breaks_in_database() {
  local query="$1" law body
  law="$(sed -n 's/^-- @law //p' "$query")"
  body="$(grep -v '^--' "$query" | tr '\n' ' ' | sed 's/; *$//')"
  case "$law" in
    'no_overlap(starts_at, ends_at, by = room_id)')
      psql "$url" -X -A -t -c "
        WITH rows AS (SELECT row_number() OVER () AS id, q.* FROM ($body) q)
        SELECT EXISTS (
          SELECT 1 FROM rows a JOIN rows b ON a.id < b.id
          WHERE a.room_id IS NOT DISTINCT FROM b.room_id
            AND a.starts_at < a.ends_at AND b.starts_at < b.ends_at
            AND a.starts_at < b.ends_at AND b.starts_at < a.ends_at
        )"
      ;;
    unique\(*)
      law="${law#unique(}"
      psql "$url" -X -A -t -c "SELECT EXISTS (SELECT 1 FROM ($body) q GROUP BY ${law%)} HAVING count(*) > 1)"
      ;;
    not_null\(*)
      law="${law#not_null(}"
      psql "$url" -X -A -t -c "SELECT EXISTS (SELECT 1 FROM ($body) q WHERE ${law%)} IS NULL)"
      ;;
    preserves_sum\(*)
      law="${law#preserves_sum(}"
      law="${law%)}"
      psql "$url" -X -A -t -c "SELECT (SELECT COALESCE(SUM(${law% -> *}), 0) FROM ${law%%.*}) IS DISTINCT FROM (SELECT COALESCE(SUM(${law#* -> }), 0) FROM ($body) q)"
      ;;
    *) echo "unsupported law in $query" >&2; return 1 ;;
  esac
}

expect_database() {
  local label="$1" expected="$2" query="$3" actual
  actual="$(law_breaks_in_database "$query")"
  if [[ $actual == "$expected" ]]; then pass "$label"; else fail "$label: database says $actual, expected $expected"; fi
}

expect_note() {
  local label="$1" pattern="$2" file="$3"
  if grep -qE "$pattern" "$file"; then pass "$label"; else fail "$label: no line matches /$pattern/"; fi
}

expect_absent() {
  local label="$1" pattern="$2" file="$3"
  if grep -qE "$pattern" "$file"; then fail "$label: a line matches /$pattern/"; else pass "$label"; fi
}

expect_text() {
  local label="$1" text="$2" file="$3"
  if grep -qF "$text" "$file"; then pass "$label"; else fail "$label: no line contains '$text'"; fi
}

expect_multiline() {
  local label="$1" text="$2" file="$3"
  if NEEDLE="$text" awk '{ buf = buf $0 "\n" } END { exit (index(buf, ENVIRON["NEEDLE"]) == 0) }' "$file"; then
    pass "$label"
  else
    fail "$label: missing expected block"
  fi
}

expect_axiom() {
  local label="$1" block="$2" file="$3" expected="${4:-1}"
  if BLOCK="$block" awk -v expected="$expected" 'BEGIN { RS = "" } $0 == ENVIRON["BLOCK"] { n++ } END { exit (n != expected) }' "$file"; then
    pass "$label"
  else
    fail "$label: expected $expected exact matches for the axiom block"
  fi
}

expect_exclusion_note() {
  local file="$1" table="$2" constraint="$3" reason="$4" lines
  local prefix="#   $table: EXCLUDE constraint \"$constraint\" "
  lines="$(grep -F "$prefix" "$file" || true)"
  if [[ $lines == "$prefix"* && $lines != *$'\n'* && ${lines#"$prefix"} == *"$reason"* ]]; then
    pass "$constraint is reported once ($reason)"
  else
    fail "$constraint: expected one EXCLUDE note mentioning '$reason', got '$lines'"
  fi
}

expect_exclusion_count() {
  local file="$1" namespace="$2" expected="$3" total inferred omitted
  total="$(psql "$url" -X -A -t -c "SELECT count(*) FROM pg_constraint WHERE contype = 'x' AND connamespace = '$namespace'::regnamespace")"
  inferred="$(grep -c '^kind = "no_overlap"$' "$file" || true)"
  omitted="$(grep -c '^#   .*: EXCLUDE constraint ' "$file" || true)"
  if ((inferred == expected && inferred + omitted == total)); then
    pass "$namespace accounts for all $total exclusions ($inferred inferred, $omitted omitted)"
  else
    fail "$namespace has $inferred axioms and $omitted notes for $total exclusions, expected $expected axioms"
  fi
}

expect_exclusions() {
  local bookings="$work/bookings.toml" slots="$work/slots.toml" query="$here/cases/precise-exclude-no-overlap.sql" constraint reason
  local booking=$'[[axioms]]\nkind = "no_overlap"\nschema = "public"\ntable = "bookings"\nstart = "starts_at"\nend = "ends_at"\nby = ["room_id"]'
  local slot=$'[[axioms]]\nkind = "no_overlap"\nschema = "schedules"\ntable = "Slots"\n'
  expect_axiom "bookings has exactly one room-scoped axiom" "$booking" "$schema"
  expect_axiom "bookings retains its primary key" $'[[axioms]]\nkind = "unique"\nschema = "public"\ntable = "bookings"\ncolumns = ["booking_id"]' "$schema"
  expect_exclusion_note "$schema" public.unassigned unassigned_room 'nullable equality'
  expect_exclusion_note "$schema" public.tentative confirmed_room 'WHERE'
  expect_exclusion_note "$schema" public.stored_ranges stored_period 'range column'
  if [[ $major -ge 18 ]]; then
    expect_text "unvalidated room key stays nullable" 'public.unassigned: NOT NULL on "room_id" is NOT VALID' "$schema"
  fi
  expect_exclusion_count "$schema" public 1

  psql "$url" -X -v tables=bookings -f "$script" -o "$bookings"
  expect_absent "filtered export omits unrelated exclusions" 'EXCLUDE constraint' "$bookings"
  expect_axiom "filtered export retains bookings" "$booking" "$bookings"
  expect_exit "filtered bookings prove no_overlap" 0 "$bookings" "$query"
  BLOCK="$booking" awk 'BEGIN { RS = ""; ORS = "\n\n" } $0 != ENVIRON["BLOCK"]' "$bookings" >"$work/without.toml"
  expect_exit "removing only the inferred axiom permits overlap" 1 "$work/without.toml" "$query"

  psql "$url" -X -v tables=unassigned,tentative,stored_ranges,schedules.parent -f "$script" -o "$work/rejected.toml"
  expect_absent "unsupported exclusions produce no axiom" '^kind = "no_overlap"$' "$work/rejected.toml"
  expect_exclusion_note "$work/rejected.toml" schedules.parent parent_only 'child'
  expect_absent "filtering out other tables also drops their notes" 'schedules\.(Slots|open_slots|unsupported):' "$work/rejected.toml"

  PGOPTIONS='-c search_path=schedules,pg_catalog -c quote_all_identifiers=on' \
    psql "$url" -X -v schemas=schedules -f "$script" -o "$slots"
  expect_axiom "int4range keeps quoted keys in index order and ignores INCLUDE" "$slot"$'start = "start, at"\nend = "end, at"\nby = ["Region", "Room\\"Id"]' "$slots"
  expect_axiom "two unkeyed int8range exclusions keep both axioms" "$slot"$'start = "lo"\nend = "hi"' "$slots" 2
  expect_axiom "numrange maps numeric bounds" "$slot"$'start = "min_price"\nend = "max_price"' "$slots"
  expect_axiom "daterange maps explicit half-open bounds" "$slot"$'start = "arrival"\nend = "departure"' "$slots"
  expect_axiom "tsrange can precede an enum equality key" "$slot"$'start = "opens"\nend = "closes"\nby = ["status"]' "$slots"
  if [[ $numeric != 0 ]]; then
    printf '%s\n' '-- @law no_overlap("start, at", "end, at", by = ("Region", "Room""Id"))' \
      'SELECT * FROM schedules."Slots";' >"$work/quoted.sql"
    expect_exit "quoted compound keys prove no_overlap" 0 "$slots" "$work/quoted.sql"
    printf '%s\n' '-- @law no_overlap(arrival, departure)' \
      'SELECT arrival, departure FROM schedules."Slots";' >"$work/unkeyed.sql"
    expect_exit "explicit half-open bounds prove unkeyed no_overlap" 0 "$slots" "$work/unkeyed.sql"
    printf '%s\n' '-- @law no_overlap(starts_at, ends_at, by = room_id)' \
      'SELECT room_id, starts_at, ends_at FROM schedules.open_slots;' >"$work/open.sql"
    expect_database "duplicate open integer ranges can overlap as half-open intervals" t "$work/open.sql"
    expect_exit "open bounds cannot prove a half-open law" 1 "$slots" "$work/open.sql"
  fi
  expect_exclusion_count "$slots" schedules 6
  expect_exclusion_note "$slots" schedules.Slots 'partial\u000a[[axioms]]' 'WHERE'
  expect_exclusion_note "$slots" schedules.Slots 'partial?[[axioms]]' 'WHERE'
  expect_exclusion_note "$slots" schedules.open_slots open_period '[)'
  expect_exclusion_note "$slots" schedules.parent parent_only 'child'
  while IFS='|' read -r constraint reason; do
    expect_exclusion_note "$slots" schedules.unsupported "$constraint" "$reason"
  done <<'NOTES'
null_lower|nullable bound
null_upper|nullable bound
deferred|DEFERRABLE
computed_key|equality
computed_bound|plain columns
cast_bounds|plain columns
implicit_cast|plain columns
different_types|same sqlws type
same_column|same column
closed_bounds|[)
variable_bounds|[)
lookalike|built-in
wrong_operator|operator
other_collation|collation
repeated_key|repeats
no_range|exactly one
multirange_operator|range && operator
two_ranges|exactly one
NOTES
}

expect_before() {
  local label="$1" first="$2" second="$3" file="$4" a b
  a="$(grep -nE "$first" "$file" | head -1 | cut -d: -f1)"
  b="$(grep -nE "$second" "$file" | head -1 | cut -d: -f1)"
  if [[ -n $a && -n $b && $a -lt $b ]]; then pass "$label"; else fail "$label: /$first/ at line ${a:-none}, /$second/ at line ${b:-none}"; fi
}

expect_zone() {
  local zone="$1" written="$2" kind="$3" out="$work/zone.toml"
  PGTZ="$zone" psql "$url" -X -v tables=kv -f "$script" -o "$out"
  expect_text "TimeZone $zone is written as $written" "time_zone = \"$written\"" "$out"
  if [[ $kind == named ]]; then
    expect_text "TimeZone $zone is reported as a named zone" "#   [session]: time_zone \"$written\" is a named zone." "$out"
  else
    expect_absent "TimeZone $zone is not reported as a named zone" 'is a named zone' "$out"
  fi
}

expect_date_order() {
  local style="$1" written="$2" out="$work/order.toml"
  PGDATESTYLE="$style" psql "$url" -X -v tables=kv -f "$script" -o "$out"
  expect_text "DateStyle '$style' is written as $written" "date_order = \"$written\"" "$out"
}

expect_session_flip() {
  local query="$1" variable="$2" value="$3" label other="$work/session.toml"
  label="$(basename "$query")"
  expect_database "$label holds on real rows by default" f "$query"
  expect_exit "$label is proven by default" 0 "$schema" "$query"
  export "$variable=$value"
  psql "$url" -X -f "$script" -o "$other"
  expect_database "$label breaks on real rows with $variable=$value" t "$query"
  expect_exit "$label reports a counterexample with $variable=$value" 1 "$other" "$query"
  unset "$variable"
}

expect_refusal() {
  local label="$1" pattern="$2"
  shift 2
  local out status=0
  out="$(psql "$url" -X -f "$script" "$@" 2>&1)" || status=$?
  if [[ $status -ne 0 ]] && grep -qE "$pattern" <<<"$out"; then pass "$label"; else fail "$label: exit $status, output: ${out:0:200}"; fi
}

container_id=""
work=""
cleanup() {
  if [[ -n "$container_id" ]]; then
    docker rm -fv "$container_id" >/dev/null || fail "could not remove the test container"
    container_id=""
  fi
  if [[ -n "$work" ]]; then rm -rf "$work"; work=""; fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

for image in "${images[@]}"; do
  work="$(mktemp -d "${TMPDIR:-/tmp}/sqlws-schema.XXXXXXXX")"
  echo "== $image"
  container_id="$(docker create --name "sqlws-schema-test-$$" -e POSTGRES_PASSWORD=test -p 127.0.0.1::5432 "$image")"
  docker start "$container_id" >/dev/null
  port="$(docker port "$container_id" 5432/tcp | head -1 | sed 's/.*://')"
  url="postgresql://postgres:test@127.0.0.1:$port/postgres"
  for _ in $(seq 1 60); do
    if psql "$url" -X -q -c 'select 1' >/dev/null 2>&1; then break; fi
    sleep 1
  done
  major="$(psql "$url" -X -A -t -c "select current_setting('server_version_num')::int / 10000")"

  psql "$url" -X -q -v ON_ERROR_STOP=1 -f "$here/traps.sql" >/dev/null
  if [[ $major -ge 15 ]]; then psql "$url" -X -q -v ON_ERROR_STOP=1 -f "$here/traps-pg15.sql" >/dev/null; fi
  if [[ $major -ge 18 ]]; then
    psql "$url" -X -q -v ON_ERROR_STOP=1 -f "$here/traps-pg18.sql" \
      -c 'ALTER TABLE unassigned ADD CONSTRAINT room_required NOT NULL room_id NOT VALID' >/dev/null
  fi

  schema="$work/schema.toml"
  psql "$url" -X -f "$script" -o "$schema"
  expect_exclusions
  expect_absent "libc locale leaves text ordering unspecified" '^text_collation =' "$schema"
  if [[ $major -ge 17 ]]; then
    psql "$url" -X -q -v ON_ERROR_STOP=1 -c "CREATE DATABASE text_order TEMPLATE template0 ENCODING 'UTF8' LOCALE_PROVIDER builtin BUILTIN_LOCALE 'C.UTF-8'"
    builtin_url="${url%/*}/text_order"
    psql "$builtin_url" -X -q -v ON_ERROR_STOP=1 -c 'CREATE TABLE words (word text, abbr varchar)'
    psql "$builtin_url" -X -f "$script" -o "$work/words.toml"
    expect_text "builtin C.UTF-8 orders text" 'text_collation = "builtin_c_utf8"' "$work/words.toml"
    expect_absent "unbounded varchar needs no length warning" 'exceed the column length' "$work/words.toml"
    psql "$builtin_url" -X -q -v ON_ERROR_STOP=1 -c 'CREATE TABLE mixed (other text COLLATE "C")'
    psql "$builtin_url" -X -f "$script" -o "$work/mixed.toml"
    expect_absent "mixed collations leave ordering unspecified" '^text_collation =' "$work/mixed.toml"
  fi

  sound=("$here"/cases/sound-*.sql "$here"/cases/temporal-sound-*.sql)
  precise=("$here"/cases/precise-*.sql "$here"/cases/temporal-precise-*.sql)
  if [[ $major -ge 18 ]]; then sound+=("$here"/cases/pg18-sound-*.sql); fi
  if [[ $numeric != 0 ]]; then
    sound+=("$here"/cases/numeric-sound-*.sql)
    precise+=("$here"/cases/numeric-precise-*.sql)
  fi
  for query in "${sound[@]}"; do
    expect_database "$(basename "$query") breaks on real rows" t "$query"
    expect_exit "$(basename "$query") reports a counterexample" 1 "$schema" "$query"
  done
  for query in "${precise[@]}"; do
    if [[ $(basename "$query") == precise-nulls-not-distinct.sql && $major -lt 15 ]]; then continue; fi
    expect_database "$(basename "$query") holds on real rows" f "$query"
    expect_exit "$(basename "$query") is proven" 0 "$schema" "$query"
  done
  if [[ $opaque != 0 ]]; then
    for query in "$here"/cases/opaque-refused-*.sql; do
      expect_database "$(basename "$query") breaks on real rows" t "$query"
      expect_exit "$(basename "$query") is refused" 2 "$schema" "$query"
    done
  fi
  expect_session_flip "$here/cases/temporal-session-zone.sql" PGTZ Etc/GMT+3
  expect_session_flip "$here/cases/temporal-session-zone.sql" PGTZ America/Sao_Paulo
  expect_session_flip "$here/cases/temporal-session-date-order.sql" PGDATESTYLE 'ISO, DMY'
  expect_session_flip "$here/cases/temporal-session-zone.sql" PGTZ -5.504166666666667

  expect_note "partial unique index is reported" 'public\.orders: unique index "orders_open_per_customer" covers only' "$schema"
  expect_note "expression unique index is reported" 'public\.customers: unique index "customers_email_lower_key" is on an expression' "$schema"
  expect_note "composite foreign key is reported" 'public\.shipments: foreign key .* spans several columns' "$schema"
  expect_note "NOT VALID foreign key is reported" 'public\.shipments: foreign key "shipments_warehouse_fk" is NOT VALID' "$schema"
  expect_note "inheritance parent is reported" 'public\.vehicles: has child tables' "$schema"
  expect_note "opaque column carries its real type" 'name = "id", type = "opaque", nullable = false }, # uuid$' "$schema"
  expect_note "enum is written as opaque" 'name = "status", type = "opaque", nullable = false }, # order_status$' "$schema"
  expect_note "text array is written as opaque" 'name = "tags", type = "opaque", nullable = true }, # text\[\]$' "$schema"
  expect_note "jsonb is written as opaque" 'name = "meta", type = "opaque", nullable = true }, # jsonb$' "$schema"
  expect_note "json is written as opaque" 'name = "payload", type = "opaque", nullable = true }, # json$' "$schema"
  expect_note "domain over uuid is written as opaque" 'name = "referrer", type = "opaque", nullable = true }, # customer_ref$' "$schema"
  expect_note "text stays text" 'name = "email", type = "text", nullable = false },$' "$schema"
  expect_note "varchar is written as text" 'name = "referral_code", type = "text", nullable = true },$' "$schema"
  expect_text "varchar length warning names the column" 'referral_code character varying(12) as unrestricted text. Counterexamples can exceed the column length.' "$schema"
  expect_note "nondeterministic-collation text is written as opaque" 'name = "handle", type = "opaque", nullable = false }, # text \(nondeterministic collation\)$' "$schema"
  expect_text "opaque columns are explained" 'They are written as type = "opaque". Equality, grouping and counts use opaque values.' "$schema"
  expect_text "all selected opaque types are scalar" 'opaque_nulls = "scalar"' "$schema"
  psql "$url" -X -v tables='shapes.batches' -f "$script" -o "$work/batches.toml"
  expect_text "arrays of composites use scalar NULL tests" 'opaque_nulls = "scalar"' "$work/batches.toml"
  psql "$url" -X -v tables='kv' -f "$script" -o "$work/plain.toml"
  expect_absent "omits the setting when no columns are opaque" '^opaque_nulls =' "$work/plain.toml"
  for table in composites wrapped; do
    psql "$url" -X -v tables="public.customers,shapes.$table" -f "$script" -o "$work/$table.toml"
    expect_absent "mixed schema with $table cannot confirm scalar NULL tests" '^opaque_nulls =' "$work/$table.toml"
    expect_text "composite warning for $table" 'Leave opaque_nulls unset.' "$work/$table.toml"
  done
  if [[ $opaque != 0 ]]; then
    psql "$url" -X -At -c 'SELECT v IS NULL, v IS NOT NULL FROM shapes.composites' >"$work/nulls.txt"
    expect_text "both NULL tests can be false on a composite" 'f|f' "$work/nulls.txt"
    printf '%s\n' 'SELECT NOT (v IS NULL) AS flag FROM shapes.composites' >"$work/prior.sql"
    printf '%s\n' '-- @law same_as("prior.sql")' 'SELECT v IS NOT NULL AS flag FROM shapes.composites' >"$work/compare.sql"
    expect_exit "declines composite NULL tests" 2 "$work/composites.toml" "$work/compare.sql"
    printf '%s\n' 'SELECT NOT (id IS NULL) AS flag FROM customers' >"$work/prior.sql"
    printf '%s\n' '-- @law same_as("prior.sql")' 'SELECT id IS NOT NULL AS flag FROM customers' >"$work/compare.sql"
    expect_exit "confirms scalar NULL tests on UUIDs" 0 "$schema" "$work/compare.sql"
  fi
  expect_note "foreign key between uuid columns is written" '^child_column = "customer_id"$' "$schema"
  expect_note "foreign key through a uuid domain is written" '^child_column = "referrer"$' "$schema"
  expect_note "foreign key from cidr to inet is reported" 'public\.routes: foreign key "routes_net_fkey" joins cidr to inet\. sqlws writes both as opaque' "$schema"
  expect_absent "foreign key from cidr to inet is not written" '^child_column = "net"$' "$schema"
  for column in created_at:timestamptz happened_on:date open_time:timestamptz close_time:timestamptz \
    local_open:timestamp local_close:timestamp listed_on:date settles_on:date last_tick:timestamptz; do
    expect_note "${column%%:*} is written as ${column#*:}" "name = \"${column%%:*}\", type = \"${column#*:}\", nullable = (true|false) },\$" "$schema"
  done
  expect_note "timestamptz array stays opaque" 'name = "ticks", type = "opaque", nullable = true }, # timestamp with time zone\[\]$' "$schema"
  expect_note "domain over a timestamptz array stays opaque" 'name = "tick_batch", type = "opaque", nullable = true }, # tick_list$' "$schema"
  expect_note "time stays opaque" 'name = "open_clock", type = "opaque", nullable = true }, # time without time zone$' "$schema"
  expect_note "interval stays opaque" 'name = "bar_length", type = "opaque", nullable = true }, # interval$' "$schema"
  expect_note "foreign key from date to timestamp is reported" 'public\.candles: foreign key "candles_trade_day_fkey" joins columns that map to different sqlws types' "$schema"
  expect_note "foreign key through a date domain is written" '^child_column = "listed_on"$' "$schema"
  expect_note "numeric(20,0) is written as numeric(20,0), not int" 'name = "total", type = "numeric\(20,0\)", nullable = false },$' "$schema"
  expect_note "numeric(5,2) is written as numeric(5,2)" 'name = "discount", type = "numeric\(5,2\)", nullable = true },$' "$schema"
  expect_note "unconstrained numeric is written as numeric" 'name = "ratio", type = "numeric", nullable = true },$' "$schema"
  expect_note "domain over numeric(10,2) is written as numeric(10,2)" 'name = "fee", type = "numeric\(10,2\)", nullable = true },$' "$schema"
  expect_note "domain over a domain over numeric(10,2) is written as numeric(10,2)" 'name = "extra_fee", type = "numeric\(10,2\)", nullable = true },$' "$schema"
  expect_note "numeric array stays opaque" 'name = "legs", type = "opaque", nullable = true }, # numeric\[\]$' "$schema"
  expect_note "foreign key from numeric(10,2) to numeric(12,4) is written" '^child_column = "price"$' "$schema"
  expect_note "foreign key from int to numeric is reported" 'public\.fills: foreign key "fills_lots_fkey" joins columns that map to different sqlws types' "$schema"
  expect_note "session time zone is written" '^time_zone = "UTC"$' "$schema"
  expect_note "session date order is written" '^date_order = "MDY"$' "$schema"
  expect_text "session search_path is written" 'search_path = ["public"]' "$schema"
  expect_before "[session] comes before the first table" '^\[session\]$' '^\[\[tables\]\]$' "$schema"
  expect_note "session settings are explained" '^#   \[session\]: TimeZone, DateStyle and search_path as this connection started' "$schema"
  expect_absent "a UTC session has no named-zone note" 'is a named zone' "$schema"
  if [[ $major -ge 15 ]]; then
    expect_note "negative numeric scale is kept" 'name = "rounded_qty", type = "numeric\(2,-3\)", nullable = true },$' "$schema"
    expect_note "numeric scale above precision is kept" 'name = "tiny_rate", type = "numeric\(3,5\)", nullable = true },$' "$schema"
  fi
  if [[ $major -ge 18 ]]; then
    expect_note "NOT ENFORCED foreign key is reported" 'public\.refunds: foreign key "refunds_order_fk" is NOT ENFORCED' "$schema"
    expect_note "NOT VALID not-null is reported" 'public\.refunds: NOT NULL on "reason" is NOT VALID' "$schema"
  fi
  expect_absent "connection details stay out of the file" '127\.0\.0\.1|postgresql://|POSTGRES_PASSWORD' "$schema"
  expect_note "skipped view is named" 'Not listed \(view\): public\.paid_orders' "$schema"
  expect_text "skipped view note suggests schema.name" "Add one with -v include='schema.name'." "$schema"
  expect_note "skipped partition is counted" '1 partition is not listed' "$schema"
  expect_absent "dropped column is left out" 'legacy_code' "$schema"
  expect_absent "partition is not listed by default" 'name = "events_2026"' "$schema"
  expect_absent "view is not listed by default" 'name = "paid_orders"' "$schema"
  expect_absent "schema off the search path is not listed" 'name = "invoices"' "$schema"

  subset="$work/subset.toml"
  psql "$url" -X -v tables='orders,paid_orders' -f "$script" -o "$subset"
  expect_note "table filter keeps the named table" 'name = "orders"' "$subset"
  expect_note "table filter admits a view by name" 'public\.paid_orders: is a view' "$subset"
  expect_note "foreign key to an absent parent is reported" 'public\.orders: foreign key .* points at public\.customers, which is not in this file' "$subset"
  expect_absent "table filter drops the other tables" 'name = "customers"' "$subset"
  expect_exit "filtered schema loads in sqlws" 0 "$subset" "$here/cases/precise-primary-key.sql"

  added="$work/added.toml"
  psql "$url" -X -v include='paid_orders' -f "$script" -o "$added"
  expect_note "include adds a view" 'public\.paid_orders: is a view' "$added"
  expect_note "include keeps the default tables" 'name = "customers"' "$added"
  expect_absent "an included view is no longer reported as skipped" 'Not listed \(view\): public\.paid_orders' "$added"

  foreign="$work/foreign.toml"
  psql "$url" -X -v tables='remote_prices' -f "$script" -o "$foreign"
  expect_note "foreign table drops numeric precision and scale" 'name = "amount", type = "numeric", nullable = true },$' "$foreign"
  expect_note "foreign table note mentions numeric precision/scale" 'public\.remote_prices: is a foreign table\. The database does not enforce its constraints or numeric precision/scale' "$foreign"

  both="$work/both.toml"
  psql "$url" -X -v schemas='billing,public' -f "$script" -o "$both"
  expect_text "multi-schema search_path is written in order" 'search_path = ["billing", "public"]' "$both"
  expect_multiline "billing.orders is emitted" $'[[tables]]\nschema = "billing"\nname = "orders"' "$both"
  expect_multiline "public.orders is emitted alongside billing.orders" $'[[tables]]\nschema = "public"\nname = "orders"' "$both"
  expect_multiline "billing.invoices is emitted" $'[[tables]]\nschema = "billing"\nname = "invoices"' "$both"
  expect_multiline "cross-schema foreign key is written" $'[[axioms]]\nkind = "foreign_key"\nchild_schema = "billing"\nchild_table = "invoices"\nchild_column = "order_id"\nparent_schema = "public"\nparent_table = "orders"\nparent_column = "order_id"' "$both"
  expect_absent "shadowing note is gone" 'left out' "$both"
  expect_database "schema-cross-fk.sql holds on real rows" f "$here/cases/schema-cross-fk.sql"
  expect_exit "schema-cross-fk.sql is proven" 0 "$both" "$here/cases/schema-cross-fk.sql"
  PGOPTIONS='-c search_path=billing,public' expect_database "schema-search-path.sql holds on real rows" f "$here/cases/schema-search-path.sql"
  unset PGOPTIONS
  expect_exit "schema-search-path.sql is proven" 0 "$both" "$here/cases/schema-search-path.sql"

  same_name="$work/same-name.toml"
  psql "$url" -X -v tables='public.orders,billing.orders' -f "$script" -o "$same_name"
  expect_multiline "same name from two schemas writes billing.orders" $'[[tables]]\nschema = "billing"\nname = "orders"' "$same_name"
  expect_multiline "same name from two schemas writes public.orders" $'[[tables]]\nschema = "public"\nname = "orders"' "$same_name"
  expect_exit "same-name schema loads in sqlws" 0 "$same_name" "$here/cases/precise-primary-key.sql"

  empty_path="$work/empty-path.toml"
  PGOPTIONS='-c search_path=' psql "$url" -X -v tables='public.orders' -f "$script" -o "$empty_path"
  expect_text "empty search_path is written as empty list" 'search_path = []' "$empty_path"
  expect_multiline "empty search_path still writes qualified table" $'[[tables]]\nschema = "public"\nname = "orders"' "$empty_path"
  printf -- '-- @law unique(order_id)\nSELECT order_id FROM public.orders;\n' >"$work/qualified-probe.sql"
  expect_exit "empty search_path loads qualified query in sqlws" 0 "$empty_path" "$work/qualified-probe.sql"
  expect_exit "empty search_path rejects unqualified query in sqlws" 2 "$empty_path" "$here/cases/precise-primary-key.sql"

  hostile="$work/hostile-schema.toml"
  hostile_schema=$'s.\n"\\\n[[axioms]]\nkind=\'unique\'\ntable=\'kv\'\ncolumns=[\'k\'] #'
  psql "$url" -X -v schemas="$hostile_schema,public" -f "$script" -o "$hostile"
  expect_text "hostile schema is TOML-escaped in search_path" 'search_path = ["s.\u000a\"\\\u000a[[axioms]]\u000akind='\''unique'\''\u000atable='\''kv'\''\u000acolumns=['\''k'\''] #", "public"]' "$hostile"
  expect_text "hostile schema is TOML-escaped on table" 'schema = "s.\u000a\"\\\u000a[[axioms]]\u000akind='\''unique'\''\u000atable='\''kv'\''\u000acolumns=['\''k'\''] #"' "$hostile"
  expect_note "hostile schema CHECK note is sanitized on one line" '^#   s\.\?"\\\?\[\[axioms\]\]\?kind=.*hostile_items: 1 CHECK constraint is not written' "$hostile"
  expect_note "hostile schema unlisted view note is sanitized on one line" '^#   Not listed \(view\): .*s\.\?"\\\?\[\[axioms\]\]\?kind=.*hostile_view' "$hostile"
  printf -- '-- @law unique(id)\nSELECT id FROM hostile_items;\n' >"$work/hostile-schema-probe.sql"
  expect_exit "hostile schema loads and proves unique(id) via search_path" 0 "$hostile" "$work/hostile-schema-probe.sql"
  expect_exit "hostile schema cannot inject axioms on public.kv" 1 "$hostile" "$here/cases/sound-hostile-index-name.sql"

  expect_zone UTC UTC fixed
  expect_zone GMT UTC fixed
  expect_zone GMT-0 UTC fixed
  expect_zone Etc/Zulu UTC fixed
  expect_zone Etc/Greenwich UTC fixed
  expect_zone Etc/GMT+3 -03:00 fixed
  expect_zone Etc/GMT-14 +14:00 fixed
  expect_zone UTC+3 -03:00 fixed
  expect_zone '<+05:30>-05:30' +05:30 fixed
  expect_zone -3 -03:00 fixed
  expect_zone 5.504166666666667 +05:30:15 fixed
  expect_zone -5.504166666666667 -05:30:15 fixed
  expect_zone 0.0125 +00:00:45 fixed
  expect_zone 15.999722222222223 +15:59:59 fixed
  expect_zone -15.999722222222223 -15:59:59 fixed
  expect_zone FOO-15:59 +15:59 fixed
  expect_zone 16 '<+16>-16' named
  expect_zone FOO-16 FOO-16 named
  expect_zone FOO-20 FOO-20 named
  expect_zone America/Sao_Paulo America/Sao_Paulo named
  expect_zone Europe/London Europe/London named
  expect_zone EST5EDT EST5EDT named
  expect_date_order 'SQL, DMY' DMY
  expect_date_order German DMY
  expect_date_order 'ISO, YMD' YMD

  expect_refusal "unknown table is refused" 'sqlws-schema: not found: nope' -v tables='orders,nope'
  expect_refusal "unknown include is refused" 'sqlws-schema: not found: nope' -v include='nope'
  expect_refusal "empty schema list is refused" 'no tables found in schemas: nowhere' -v schemas='nowhere'
  expect_refusal "empty schema element is refused" 'sqlws-schema: empty schema name in -v schemas\.' -v schemas='public,'
  expect_refusal "\$user in schemas is refused" 'sqlws-schema: search_path contains "\$user"' -v schemas='$user,public'
  expect_refusal "three-part table name is refused" 'sqlws-schema: not found: mydb\.public\.orders' -v tables='mydb.public.orders'
  expect_refusal "extra-dot table name does not truncate" 'sqlws-schema: not found: public\.orders\.extra' -v tables='public.orders.extra'
  PGOPTIONS='-c search_path=' expect_refusal "empty search_path without tables is refused" 'sqlws-schema: no tables found; search_path is empty\. Pass -v schemas or -v tables\.'
  unset PGOPTIONS

  cleanup
done

echo "failures: $failures"
exit "$((failures > 0))"
