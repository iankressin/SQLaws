CREATE TYPE order_status AS ENUM ('open', 'paid', 'void');
CREATE DOMAIN positive_int AS integer CHECK (VALUE > 0);

CREATE TABLE customers (
  id uuid PRIMARY KEY,
  email text NOT NULL,
  referral_code varchar(12) UNIQUE,
  tax_id text,
  vip boolean NOT NULL DEFAULT false,
  created_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX customers_email_lower_key ON customers (lower(email));

CREATE TABLE orders (
  order_id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  customer_id uuid NOT NULL REFERENCES customers (id),
  status order_status NOT NULL,
  amount_cents integer NOT NULL CHECK (amount_cents >= 0),
  quantity positive_int NOT NULL,
  total numeric(20, 0) NOT NULL,
  discount numeric(5, 2),
  tags text[],
  meta jsonb,
  external_ref text,
  legacy_code text
);
ALTER TABLE orders DROP COLUMN legacy_code;
CREATE UNIQUE INDEX orders_open_per_customer ON orders (customer_id) WHERE status = 'open';
CREATE UNIQUE INDEX orders_external_ref_key ON orders (external_ref) INCLUDE (amount_cents);

INSERT INTO customers (id, email, referral_code, tax_id) VALUES
  ('00000000-0000-0000-0000-000000000001', 'a@example.com', NULL, 'T-1'),
  ('00000000-0000-0000-0000-000000000002', 'b@example.com', NULL, NULL);
INSERT INTO orders (customer_id, status, amount_cents, quantity, total) VALUES
  ('00000000-0000-0000-0000-000000000001', 'paid', 100, 1, 100),
  ('00000000-0000-0000-0000-000000000001', 'paid', 200, 1, 200);

CREATE TABLE order_lines (
  order_id bigint NOT NULL REFERENCES orders (order_id),
  line_no integer NOT NULL,
  sku text NOT NULL,
  PRIMARY KEY (order_id, line_no)
);

CREATE TABLE warehouses (
  warehouse_id integer PRIMARY KEY,
  name text NOT NULL
);

CREATE TABLE shipments (
  shipment_id integer PRIMARY KEY,
  order_id bigint NOT NULL,
  line_no integer,
  warehouse_id integer,
  FOREIGN KEY (order_id, line_no) REFERENCES order_lines (order_id, line_no)
);
INSERT INTO shipments (shipment_id, order_id, line_no, warehouse_id) VALUES (1, 999, NULL, 42);
ALTER TABLE shipments
  ADD CONSTRAINT shipments_warehouse_fk FOREIGN KEY (warehouse_id)
  REFERENCES warehouses (warehouse_id) NOT VALID;

CREATE TABLE "AuditLog" (
  "Id" integer PRIMARY KEY,
  "ActorId" uuid REFERENCES customers (id),
  payload json
);

CREATE TABLE events (
  event_id bigint NOT NULL,
  happened_on date NOT NULL,
  kind text,
  PRIMARY KEY (event_id, happened_on)
) PARTITION BY RANGE (happened_on);
CREATE TABLE events_2026 PARTITION OF events FOR VALUES FROM ('2026-01-01') TO ('2027-01-01');
INSERT INTO events (event_id, happened_on, kind) VALUES (1, '2026-01-01', 'x'), (1, '2026-01-02', 'x');

CREATE TABLE vehicles (
  vehicle_id integer PRIMARY KEY,
  plate text UNIQUE
);
CREATE TABLE trucks (payload_kg integer) INHERITS (vehicles);
INSERT INTO vehicles (vehicle_id, plate) VALUES (1, 'AAA');
INSERT INTO trucks (vehicle_id, plate, payload_kg) VALUES (1, 'AAA', 1000);

CREATE VIEW paid_orders AS
  SELECT order_id, customer_id, amount_cents FROM orders WHERE status = 'paid';

CREATE SCHEMA shapes;
CREATE TYPE shapes.pair AS (a integer, b integer);
CREATE DOMAIN shapes.pair_value AS shapes.pair;
CREATE DOMAIN shapes.nested_pair AS shapes.pair_value;
CREATE TABLE shapes.composites (v shapes.pair);
INSERT INTO shapes.composites VALUES (ROW(1, NULL)), (ROW(1, 2));
CREATE TABLE shapes.wrapped (v shapes.nested_pair);
CREATE TABLE shapes.batches (v shapes.pair[]);

CREATE SCHEMA billing;
CREATE TABLE billing.invoices (
  invoice_id integer PRIMARY KEY,
  order_id bigint NOT NULL REFERENCES public.orders (order_id),
  paid boolean
);
CREATE TABLE billing.orders (
  id integer PRIMARY KEY
);
INSERT INTO billing.invoices (invoice_id, order_id, paid) VALUES (10, 1, true), (20, 2, false);
INSERT INTO billing.orders (id) VALUES (1), (2);

CREATE SCHEMA U&"s.\000A""\005C\000A[[axioms]]\000Akind='unique'\000Atable='kv'\000Acolumns=['k'] #";
CREATE TABLE U&"s.\000A""\005C\000A[[axioms]]\000Akind='unique'\000Atable='kv'\000Acolumns=['k'] #".hostile_items (
  id integer PRIMARY KEY,
  note text CHECK (note <> '')
);
CREATE VIEW U&"s.\000A""\005C\000A[[axioms]]\000Akind='unique'\000Atable='kv'\000Acolumns=['k'] #".hostile_view AS
  SELECT id FROM U&"s.\000A""\005C\000A[[axioms]]\000Akind='unique'\000Atable='kv'\000Acolumns=['k'] #".hostile_items;

CREATE TABLE kv (k integer, v integer);
INSERT INTO kv (k, v) VALUES (1, 1), (1, 1);
CREATE UNIQUE INDEX U&"x\000A[[axioms]]\000Akind='unique'\000Atable='kv'\000Acolumns=['k'] #" ON kv (k) WHERE v > 100;
CREATE VIEW U&"v\000A[[axioms]]\000Akind='unique'\000Atable='kv'\000Acolumns=['v'] #" AS SELECT 1 AS one;
CREATE TYPE U&"e\000A]\000A[[axioms]]\000Akind='unique'\000Atable='kw'\000Acolumns=['id' #" AS ENUM ('a');
CREATE TABLE kw (id integer, c U&"e\000A]\000A[[axioms]]\000Akind='unique'\000Atable='kw'\000Acolumns=['id' #");
INSERT INTO kw (id, c) VALUES (1, 'a'), (1, 'a');
ALTER TABLE kv ADD COLUMN U&"odd\0001name" integer;

CREATE DOMAIN trading_day AS date;
CREATE DOMAIN settlement_day AS trading_day;
CREATE DOMAIN tick_time AS timestamp(3) with time zone;
CREATE DOMAIN tick_list AS timestamptz[];
CREATE TABLE listing_days (day date PRIMARY KEY);
CREATE TABLE trading_calendar (day_start timestamp PRIMARY KEY);
CREATE TABLE candles (
  token text NOT NULL,
  open_time timestamptz NOT NULL,
  close_time timestamp(3) with time zone,
  local_open timestamp without time zone,
  local_close timestamp(0),
  trade_day date REFERENCES trading_calendar (day_start),
  listed_on trading_day REFERENCES listing_days (day),
  settles_on settlement_day,
  last_tick tick_time,
  ticks timestamptz[],
  tick_batch tick_list,
  open_clock time,
  bar_length interval,
  PRIMARY KEY (token, open_time)
);
INSERT INTO candles (token, open_time, close_time) VALUES
  ('BTC', '2026-11-01 00:00:00+00', NULL),
  ('ETH', '2026-11-01 00:00:00+00', '2026-11-01 01:00:00+00'),
  ('BTC', '2026-11-01 01:00:00+00', '2026-11-01 02:00:00+00');

INSERT INTO orders (customer_id, status, amount_cents, quantity, total, discount) VALUES
  ('00000000-0000-0000-0000-000000000002', 'void', 0, 1, 'NaN', 2.5);
CREATE DOMAIN money_amount AS numeric(10, 2);
CREATE DOMAIN fee_amount AS money_amount;
CREATE TABLE price_levels (price numeric(12, 4) PRIMARY KEY);
CREATE TABLE lot_sizes (size numeric PRIMARY KEY);
CREATE TABLE fills (
  fill_id integer PRIMARY KEY,
  price numeric(10, 2) REFERENCES price_levels (price),
  lots integer REFERENCES lot_sizes (size),
  fee money_amount,
  extra_fee fee_amount,
  ratio numeric,
  legs numeric[]
);
CREATE FOREIGN DATA WRAPPER dummy_fdw;
CREATE SERVER dummy_srv FOREIGN DATA WRAPPER dummy_fdw;
CREATE FOREIGN TABLE remote_prices (amount numeric(10, 2) NOT NULL) SERVER dummy_srv;
INSERT INTO price_levels (price) VALUES (1.5), ('NaN');
INSERT INTO lot_sizes (size) VALUES (1), (10);
INSERT INTO fills (fill_id, price, lots, fee, ratio, legs) VALUES
  (1, 1.5, 1, 0.25, '1.0', '{1.5}'),
  (2, 'NaN', 10, 0.5, '1.00', '{NaN}'),
  (3, NULL, NULL, NULL, NULL, NULL);

INSERT INTO customers (id, email, referral_code, tax_id) VALUES
  ('A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11', 'c@example.com', NULL, 'T-3');
CREATE DOMAIN customer_ref AS uuid;
CREATE TABLE referrals (
  referral_id integer PRIMARY KEY,
  referrer customer_ref REFERENCES customers (id)
);
CREATE TABLE subnets (net inet PRIMARY KEY);
CREATE TABLE routes (
  route_id integer PRIMARY KEY,
  net cidr REFERENCES subnets (net)
);
CREATE COLLATION ci_handle (provider = icu, locale = 'und-u-ks-level2', deterministic = false);
CREATE TABLE ci_users (
  handle text COLLATE ci_handle NOT NULL,
  note text
);
INSERT INTO ci_users (handle, note) VALUES ('alice', NULL);

CREATE EXTENSION IF NOT EXISTS btree_gist;
CREATE TABLE bookings (
  booking_id int PRIMARY KEY,
  room_id int NOT NULL,
  starts_at timestamptz NOT NULL,
  ends_at timestamptz NOT NULL,
  EXCLUDE USING gist (room_id WITH =, tstzrange(starts_at, ends_at) WITH &&)
);
INSERT INTO bookings VALUES
  (1, 7, '2026-01-01 10:00+00', '2026-01-01 11:00+00'),
  (2, 7, '2026-01-01 11:00+00', '2026-01-01 12:00+00'),
  (3, 8, '2026-01-01 10:00+00', '2026-01-01 11:00+00'),
  (4, 7, '2026-01-01 10:30+00', '2026-01-01 10:30+00'),
  (5, 7, '2026-01-01 10:30+00', '2026-01-01 10:30+00');

CREATE TABLE unassigned (
  room_id int, starts_at timestamptz NOT NULL, ends_at timestamptz NOT NULL,
  CONSTRAINT unassigned_room EXCLUDE USING gist (room_id WITH =, tstzrange(starts_at, ends_at) WITH &&)
);
INSERT INTO unassigned VALUES
  (NULL, '2026-01-01 10:00+00', '2026-01-01 11:00+00'),
  (NULL, '2026-01-01 10:00+00', '2026-01-01 11:00+00');

CREATE TABLE tentative (
  room_id int NOT NULL, starts_at timestamptz NOT NULL, ends_at timestamptz NOT NULL, confirmed boolean,
  CONSTRAINT confirmed_room EXCLUDE USING gist (room_id WITH =, tstzrange(starts_at, ends_at) WITH &&)
    WHERE (confirmed)
);
INSERT INTO tentative VALUES
  (7, '2026-01-01 10:00+00', '2026-01-01 11:00+00', true),
  (7, '2026-01-01 10:30+00', '2026-01-01 11:30+00', false);

CREATE TABLE stored_ranges (
  room_id int NOT NULL, period tstzrange NOT NULL,
  CONSTRAINT stored_period EXCLUDE USING gist (room_id WITH =, period WITH &&)
);
INSERT INTO stored_ranges VALUES
  (7, '[2026-01-01 10:00+00,2026-01-01 11:00+00)'),
  (7, '[2026-01-01 11:00+00,2026-01-01 12:00+00)');

CREATE SCHEMA schedules;
CREATE TABLE schedules."Slots" (
  "Room""Id" int NOT NULL, "Region" varchar NOT NULL, status order_status NOT NULL, label text,
  "end, at" int NOT NULL, "start, at" int NOT NULL,
  lo bigint NOT NULL, hi bigint NOT NULL,
  min_price numeric(8,2) NOT NULL, max_price numeric(8,2) NOT NULL,
  arrival date NOT NULL, departure date NOT NULL,
  opens timestamp NOT NULL, closes timestamp NOT NULL,
  EXCLUDE USING gist ("Region" WITH =, int4range("start, at", "end, at", '[)') WITH &&, "Room""Id" WITH =)
    INCLUDE (label),
  EXCLUDE USING gist (int8range(lo, hi) WITH &&),
  EXCLUDE USING gist (int8range(lo, hi, '[)') WITH &&),
  EXCLUDE USING gist (numrange(min_price, max_price) WITH &&),
  EXCLUDE USING gist (daterange(arrival, departure, '[)') WITH &&),
  EXCLUDE USING gist (tsrange(opens, closes) WITH &&, status WITH =),
  CONSTRAINT U&"partial\000A[[axioms]]" EXCLUDE USING gist (int4range("start, at", "end, at") WITH &&)
    WHERE (label IS NULL),
  CONSTRAINT "partial?[[axioms]]" EXCLUDE USING gist (int4range("start, at", "end, at") WITH &&)
    WHERE (label IS NOT NULL)
);

CREATE FUNCTION schedules.int4range(int, int) RETURNS int4range
  LANGUAGE sql IMMUTABLE AS 'SELECT pg_catalog.int4range($1, $1)';
CREATE FUNCTION schedules.pg_get_expr(pg_node_tree, oid) RETURNS text
  LANGUAGE sql IMMUTABLE AS 'SELECT NULL::text';
CREATE TABLE schedules.unsupported (
  room_id int NOT NULL, lo int NOT NULL, hi int NOT NULL, optional int, bounds text NOT NULL,
  amount numeric(8,2) NOT NULL, total numeric(10,2) NOT NULL, small_lo smallint NOT NULL,
  CONSTRAINT null_lower EXCLUDE USING gist (int4range(optional, hi) WITH &&),
  CONSTRAINT null_upper EXCLUDE USING gist (int4range(lo, optional) WITH &&),
  CONSTRAINT deferred EXCLUDE USING gist (int4range(lo, hi) WITH &&) DEFERRABLE,
  CONSTRAINT computed_key EXCLUDE USING gist ((room_id + 1) WITH =, int4range(lo, hi) WITH &&),
  CONSTRAINT computed_bound EXCLUDE USING gist (int4range(lo + 1, hi) WITH &&),
  CONSTRAINT cast_bounds EXCLUDE USING gist (int8range(lo::bigint, hi::bigint) WITH &&),
  CONSTRAINT implicit_cast EXCLUDE USING gist (int4range(small_lo, hi) WITH &&),
  CONSTRAINT different_types EXCLUDE USING gist (numrange(amount, total) WITH &&),
  CONSTRAINT same_column EXCLUDE USING gist (int4range(lo, lo) WITH &&),
  CONSTRAINT closed_bounds EXCLUDE USING gist (int4range(lo, hi, '[]') WITH &&),
  CONSTRAINT variable_bounds EXCLUDE USING gist (int4range(lo, hi, bounds) WITH &&),
  CONSTRAINT lookalike EXCLUDE USING gist (schedules.int4range(lo, hi) WITH &&),
  CONSTRAINT wrong_operator EXCLUDE USING gist (room_id WITH <>, int4range(lo, hi) WITH &&),
  CONSTRAINT other_collation EXCLUDE USING gist (bounds COLLATE "C" WITH =, int4range(lo, hi) WITH &&),
  CONSTRAINT repeated_key EXCLUDE USING gist (room_id WITH =, room_id WITH =, int4range(lo, hi) WITH &&),
  CONSTRAINT no_range EXCLUDE USING gist (room_id WITH =),
  CONSTRAINT multirange_operator EXCLUDE USING gist (int4multirange(int4range(lo, hi)) WITH &&),
  CONSTRAINT two_ranges EXCLUDE USING gist (int4range(lo, hi) WITH &&, int4range(lo, hi) WITH &&)
);
CREATE TABLE schedules.parent (
  lo int NOT NULL, hi int NOT NULL,
  CONSTRAINT parent_only EXCLUDE USING gist (int4range(lo, hi) WITH &&)
);
CREATE TABLE schedules.child () INHERITS (schedules.parent);
INSERT INTO schedules.parent VALUES (1, 3);
INSERT INTO schedules.child VALUES (1, 3);

CREATE TABLE schedules.open_slots (
  room_id int NOT NULL, starts_at int NOT NULL, ends_at int NOT NULL,
  CONSTRAINT open_period EXCLUDE USING gist (room_id WITH =, int4range(starts_at, ends_at, '()') WITH &&)
);
INSERT INTO schedules.open_slots VALUES (7, 1, 2), (7, 1, 2);
