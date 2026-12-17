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
