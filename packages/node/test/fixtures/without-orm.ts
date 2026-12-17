import assert from "node:assert/strict"
import { sqlws } from "@sqlws/node"

const schemaFile = new URL("./schema.toml", import.meta.url)
const verifier = await sqlws.fromFile(schemaFile)
await verifier.assertSql("SELECT order_id FROM orders", (law) => [law.unique("order_id")])
await assert.rejects(sqlws.fromDrizzle({ schemaFile }), { name: "CheckError", message: /Install.*0\.44/ })
