import { count, eq } from "drizzle-orm"
import { integer, pgTable } from "drizzle-orm/pg-core"
import { drizzle } from "drizzle-orm/pg-proxy"

export const orders = pgTable("orders", {
  orderId: integer("order_id").primaryKey(),
  customerId: integer("customer_id").notNull(),
})

export const payments = pgTable("payments", {
  paymentId: integer("payment_id").primaryKey(),
  orderId: integer("order_id")
    .notNull()
    .references(() => orders.orderId),
})

export const db = drizzle(async () => {
  throw new Error("A check must not run the query.")
})

export function orderReport() {
  return db
    .select({ orderId: orders.orderId, paymentCount: count(payments.orderId).as("payment_count") })
    .from(orders)
    .leftJoin(payments, eq(orders.orderId, payments.orderId))
    .groupBy(orders.orderId)
}

export function orderReportCountingRows() {
  return db
    .select({ orderId: orders.orderId, paymentCount: count().as("payment_count") })
    .from(orders)
    .leftJoin(payments, eq(orders.orderId, payments.orderId))
    .groupBy(orders.orderId)
}
