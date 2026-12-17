import { DataSource, EntitySchema } from "typeorm"

export class Order {
  declare orderId: number
  declare customerId: number
}

export class Payment {
  declare paymentId: number
  declare orderId: number
  declare order: Order
}

const orderSchema = new EntitySchema<Order>({
  name: "Order",
  target: Order,
  tableName: "orders",
  columns: {
    orderId: { name: "order_id", type: "int", primary: true },
    customerId: { name: "customer_id", type: "int" },
  },
})

const paymentSchema = new EntitySchema<Payment>({
  name: "Payment",
  target: Payment,
  tableName: "payments",
  columns: {
    paymentId: { name: "payment_id", type: "int", primary: true },
    orderId: { name: "order_id", type: "int" },
  },
  relations: {
    order: { type: "many-to-one", target: "Order", joinColumn: { name: "order_id" }, nullable: false },
  },
})

export async function offlineDataSource(): Promise<DataSource> {
  const dataSource = new DataSource({ type: "postgres", entities: [orderSchema, paymentSchema] })
  await dataSource["buildMetadatas"]()
  return dataSource
}

export function orderReport(dataSource: DataSource, counted: "p.paymentId" | "*") {
  return dataSource
    .getRepository(Order)
    .createQueryBuilder("o")
    .select("o.orderId", "order_id")
    .addSelect(`COUNT(${counted})`, "payment_count")
    .leftJoin(Payment, "p", "p.orderId = o.orderId")
    .groupBy("o.orderId")
}
