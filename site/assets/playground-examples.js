"use strict";

(function attach(factory) {
  const examples = factory();
  if (typeof module === "object" && module !== null && typeof module.exports === "object") {
    module.exports = examples;
  }
  if (typeof window !== "undefined") {
    window.SQLWS_PLAYGROUND_EXAMPLES = examples;
  }
})(function build() {
  const sql = (strings) => strings.raw.join("").replace(/^\n/, "").replace(/\s+$/, "");

  const revenueReport = {
    id: "revenue-report",
    title: "Customer revenue report",
    summary: "Three tables, joins and GROUP BY: one row per customer with revenue and cash collected.",
    level: "medium",
    catalog: {
      tables: [
        {
          name: "customers",
          columns: [
            { name: "customer_id", type: "int", nullable: false, values: [1, 2, 3] },
            { name: "name", type: "text", nullable: false, values: ["Ada", "Grace"] },
          ],
        },
        {
          name: "orders",
          columns: [
            { name: "order_id", type: "int", nullable: false, values: [10, 11, 12] },
            { name: "customer_id", type: "int", nullable: false, values: [1, 2, 3] },
            { name: "status", type: "text", nullable: false, values: ["paid", "cancelled"] },
            { name: "amount", type: "int", nullable: false, values: [50, 80] },
          ],
        },
        {
          name: "payments",
          columns: [
            { name: "payment_id", type: "int", nullable: false, values: [100, 101, 102] },
            { name: "order_id", type: "int", nullable: false, values: [10, 11, 12] },
            { name: "amount", type: "int", nullable: false, values: [30, 50] },
          ],
        },
      ],
      axioms: [
        { kind: "unique", table: "customers", columns: ["customer_id"] },
        { kind: "unique", table: "orders", columns: ["order_id"] },
        { kind: "unique", table: "payments", columns: ["payment_id"] },
        {
          kind: "foreign_key",
          child_table: "orders",
          child_column: "customer_id",
          parent_table: "customers",
          parent_column: "customer_id",
        },
        {
          kind: "foreign_key",
          child_table: "payments",
          child_column: "order_id",
          parent_table: "orders",
          parent_column: "order_id",
        },
      ],
    },
    bugs: [
      {
        id: "payments-fan-out",
        title: "Revenue counted once per payment",
        gotcha: "LEFT JOIN fan-out",
        law: "preserves_sum(orders.amount -> revenue)",
        bug: "An order paid in two parts matches two payment rows, so the join repeats the order and its amount is added twice.",
        fix: "Total the payments per order in a CTE first, so each order joins at most one row.",
        culprits: { payments: [{ payment_id: 100 }, { payment_id: 101 }] },
        culpritCode: ["LEFT JOIN payments p ON p.order_id = o.order_id"],
        broken: sql`
SELECT c.customer_id,
       SUM(o.amount) AS revenue,
       SUM(p.amount) AS collected
FROM customers c
JOIN orders o ON o.customer_id = c.customer_id
LEFT JOIN payments p ON p.order_id = o.order_id
GROUP BY c.customer_id`,
        fixed: sql`
WITH paid AS (
  SELECT p.order_id, SUM(p.amount) AS collected
  FROM payments p
  GROUP BY p.order_id
)
SELECT c.customer_id,
       SUM(o.amount) AS revenue,
       SUM(pd.collected) AS collected
FROM customers c
JOIN orders o ON o.customer_id = c.customer_id
LEFT JOIN paid pd ON pd.order_id = o.order_id
GROUP BY c.customer_id`,
      },
      {
        id: "where-drops-customers",
        title: "Customers with no open orders vanish",
        gotcha: "NULL in WHERE after a LEFT JOIN",
        law: "preserves_count(customers)",
        bug: "A customer with no orders gets a NULL status from the LEFT JOIN, and NULL <> 'cancelled' is not true, so WHERE drops the customer.",
        fix: "Move the status test into the ON clause, so it only decides which orders match.",
        culprits: { customers: [{ customer_id: 1 }] },
        culpritCode: ["WHERE o.status <> 'cancelled'"],
        broken: sql`
SELECT c.customer_id,
       COUNT(o.order_id) AS open_orders
FROM customers c
LEFT JOIN orders o ON o.customer_id = c.customer_id
WHERE o.status <> 'cancelled'
GROUP BY c.customer_id`,
        fixed: sql`
SELECT c.customer_id,
       COUNT(o.order_id) AS open_orders
FROM customers c
LEFT JOIN orders o
  ON o.customer_id = c.customer_id
 AND o.status <> 'cancelled'
GROUP BY c.customer_id`,
      },
    ],
  };

  const refunds = {
    id: "invoice-refunds",
    title: "Invoices and refunds",
    summary: "Two tables and a LEFT JOIN with GROUP BY: refunds per invoice.",
    level: "simple",
    catalog: {
      tables: [
        {
          name: "invoices",
          columns: [
            { name: "invoice_id", type: "int", nullable: false, values: [101, 102, 103] },
            { name: "customer_id", type: "int", nullable: false, values: [1, 2] },
            { name: "amount", type: "int", nullable: false, values: [100, 250] },
          ],
        },
        {
          name: "refunds",
          columns: [
            { name: "refund_id", type: "int", nullable: false, values: [1, 2, 3] },
            { name: "invoice_id", type: "int", nullable: false, values: [101, 102, 103] },
            { name: "amount", type: "int", nullable: false, values: [20, 50] },
          ],
        },
      ],
      axioms: [
        { kind: "unique", table: "invoices", columns: ["invoice_id"] },
        { kind: "unique", table: "refunds", columns: ["refund_id"] },
        {
          kind: "foreign_key",
          child_table: "refunds",
          child_column: "invoice_id",
          parent_table: "invoices",
          parent_column: "invoice_id",
        },
      ],
    },
    bugs: [
      {
        id: "count-star-left-join",
        title: "Invoices without refunds report one refund",
        gotcha: "COUNT(*) after a LEFT JOIN",
        law: "preserves_count(refunds -> refund_count)",
        bug: "COUNT(*) counts rows, and the LEFT JOIN keeps one NULL-filled row for an invoice with no refunds, so that invoice shows 1.",
        fix: "Count a refunds column instead: COUNT(r.refund_id) skips the NULL row.",
        culprits: { invoices: [{ invoice_id: 101 }] },
        culpritCode: ["COUNT(*)"],
        broken: sql`
SELECT i.invoice_id,
       COUNT(*) AS refund_count
FROM invoices i
LEFT JOIN refunds r ON r.invoice_id = i.invoice_id
GROUP BY i.invoice_id`,
        fixed: sql`
SELECT i.invoice_id,
       COUNT(r.refund_id) AS refund_count
FROM invoices i
LEFT JOIN refunds r ON r.invoice_id = i.invoice_id
GROUP BY i.invoice_id`,
      },
      {
        id: "group-by-wrong-side",
        title: "Unrefunded invoices merge into one NULL row",
        gotcha: "GROUP BY the key from the wrong side of a LEFT JOIN",
        law: "not_null(invoice_id)",
        bug: "The query takes invoice_id from refunds, which is NULL for every invoice without a refund, so they all collapse into one row with no id.",
        fix: "Select and group by i.invoice_id, the side of the LEFT JOIN that is never NULL.",
        culprits: { invoices: [{ invoice_id: 101 }] },
        culpritCode: ["SELECT r.invoice_id", "GROUP BY r.invoice_id"],
        broken: sql`
SELECT r.invoice_id,
       SUM(r.amount) AS refunded
FROM invoices i
LEFT JOIN refunds r ON r.invoice_id = i.invoice_id
GROUP BY r.invoice_id`,
        fixed: sql`
SELECT i.invoice_id,
       SUM(r.amount) AS refunded
FROM invoices i
LEFT JOIN refunds r ON r.invoice_id = i.invoice_id
GROUP BY i.invoice_id`,
      },
    ],
  };

  const bookings = {
    id: "hotel-bookings",
    title: "Hotel bookings",
    summary: "Date ranges and a two-column key: the database already forbids double bookings.",
    level: "simple",
    catalog: {
      tables: [
        {
          name: "rooms",
          columns: [
            { name: "hotel_id", type: "int", nullable: false, values: [1, 2] },
            { name: "room_no", type: "int", nullable: false, values: [101, 102] },
            { name: "room_type", type: "text", nullable: false, values: ["single", "double"] },
          ],
        },
        {
          name: "bookings",
          columns: [
            { name: "booking_id", type: "int", nullable: false, values: [1, 2, 3] },
            { name: "hotel_id", type: "int", nullable: false, values: [1, 2] },
            { name: "room_no", type: "int", nullable: false, values: [101, 102] },
            { name: "guest", type: "text", nullable: false, values: ["Ana", "Ben"] },
            { name: "check_in", type: "date", nullable: false, values: ["2026-07-01", "2026-07-02"] },
            { name: "check_out", type: "date", nullable: false, values: ["2026-07-02", "2026-07-03"] },
          ],
        },
      ],
      axioms: [
        { kind: "unique", table: "rooms", columns: ["hotel_id", "room_no"] },
        { kind: "unique", table: "bookings", columns: ["booking_id"] },
        { kind: "no_overlap", table: "bookings", start: "check_in", end: "check_out", by: ["hotel_id", "room_no"] },
      ],
    },
    bugs: [
      {
        id: "partial-key-join",
        title: "Room calendar shows double bookings",
        gotcha: "Joining on part of a composite key",
        law: "no_overlap(check_in, check_out, by = (hotel_id, room_no))",
        bug: "Rooms are identified by hotel_id and room_no, but the join uses room_no alone, so a booking matches room 101 in every hotel and appears twice.",
        fix: "Join on the whole key: hotel_id and room_no.",
        culprits: { rooms: [{ hotel_id: 1, room_no: 101 }, { hotel_id: 2, room_no: 101 }] },
        culpritCode: ["ON r.room_no = b.room_no"],
        broken: sql`
SELECT b.hotel_id, b.room_no, r.room_type,
       b.check_in, b.check_out
FROM bookings b
JOIN rooms r ON r.room_no = b.room_no`,
        fixed: sql`
SELECT b.hotel_id, b.room_no, r.room_type,
       b.check_in, b.check_out
FROM bookings b
JOIN rooms r
  ON r.hotel_id = b.hotel_id
 AND r.room_no = b.room_no`,
      },
      {
        id: "between-checkout-day",
        title: "Two bookings in one room on the same night",
        gotcha: "BETWEEN includes the end date",
        law: "unique(hotel_id, room_no)",
        bug: "BETWEEN includes both ends, so a booking that checks out on July 2 still counts as staying the night of July 2, and the room shows two bookings for that night.",
        fix: "Treat check_out as exclusive: check_in <= the night < check_out.",
        culprits: { bookings: [{ booking_id: 1 }, { booking_id: 2 }] },
        culpritCode: ["BETWEEN b.check_in AND b.check_out"],
        broken: sql`
SELECT b.hotel_id, b.room_no, b.booking_id, b.check_in, b.check_out
FROM bookings b
WHERE DATE '2026-07-02' BETWEEN b.check_in AND b.check_out`,
        fixed: sql`
SELECT b.hotel_id, b.room_no, b.booking_id, b.check_in, b.check_out
FROM bookings b
WHERE b.check_in <= DATE '2026-07-02'
  AND b.check_out > DATE '2026-07-02'`,
      },
    ],
  };

  const contacts = {
    id: "billing-contacts",
    title: "Billing contacts",
    summary: "A customer can have a billing and a support contact: one row per customer is harder than it looks.",
    level: "simple",
    catalog: {
      tables: [
        {
          name: "customers",
          columns: [
            { name: "customer_id", type: "int", nullable: false, values: [1, 2, 3] },
            { name: "name", type: "text", nullable: false, values: ["Ada", "Grace"] },
          ],
        },
        {
          name: "contacts",
          columns: [
            { name: "contact_id", type: "int", nullable: false, values: [1, 2, 3] },
            { name: "customer_id", type: "int", nullable: false, values: [1, 2, 3] },
            { name: "kind", type: "text", nullable: false, values: ["billing", "support"] },
            { name: "email", type: "text", nullable: false, values: ["ap@acme.test", "help@acme.test"] },
          ],
        },
      ],
      axioms: [
        { kind: "unique", table: "customers", columns: ["customer_id"] },
        { kind: "unique", table: "contacts", columns: ["contact_id"] },
        { kind: "unique", table: "contacts", columns: ["customer_id", "kind"] },
        {
          kind: "foreign_key",
          child_table: "contacts",
          child_column: "customer_id",
          parent_table: "customers",
          parent_column: "customer_id",
        },
      ],
    },
    bugs: [
      {
        id: "distinct-is-not-per-customer",
        title: "DISTINCT still returns two rows per customer",
        gotcha: "DISTINCT removes duplicate rows, not duplicate keys",
        law: "at_most_once(customers)",
        bug: "DISTINCT only removes rows that are identical, and a customer whose billing and support emails differ still gets two rows.",
        fix: "Pick the billing contact in the ON clause; the database allows one contact per kind.",
        culprits: { contacts: [{ contact_id: 1 }, { contact_id: 2 }] },
        culpritCode: ["DISTINCT"],
        broken: sql`
SELECT DISTINCT c.customer_id, ct.email
FROM customers c
LEFT JOIN contacts ct ON ct.customer_id = c.customer_id`,
        fixed: sql`
SELECT c.customer_id, ct.email
FROM customers c
LEFT JOIN contacts ct
  ON ct.customer_id = c.customer_id
 AND ct.kind = 'billing'`,
      },
      {
        id: "inner-join-drops-customers",
        title: "Customers without a billing contact are missing",
        gotcha: "INNER JOIN drops rows with no match",
        law: "at_least_once(customers)",
        bug: "An inner JOIN keeps only customers that have a billing contact, so the others silently drop out of the list.",
        fix: "Use LEFT JOIN so every customer stays, with a NULL email when there is no billing contact.",
        culprits: { customers: [{ customer_id: 1 }] },
        culpritCode: ["JOIN contacts ct"],
        broken: sql`
SELECT c.customer_id, c.name, ct.email
FROM customers c
JOIN contacts ct
  ON ct.customer_id = c.customer_id
 AND ct.kind = 'billing'`,
        fixed: sql`
SELECT c.customer_id, c.name, ct.email
FROM customers c
LEFT JOIN contacts ct
  ON ct.customer_id = c.customer_id
 AND ct.kind = 'billing'`,
      },
    ],
  };

  return {
    defaultId: revenueReport.id,
    scenarios: [revenueReport, refunds, bookings, contacts],
  };
});
