import type { DrizzleQuery, DrizzleTable } from "./drizzle-types.ts"
import type { PrismaQuery } from "./prisma.ts"
import type { ScopedQuery } from "./query.ts"
import type { SqlTable, TableDefinition } from "./tables.ts"
import type { EntityClass } from "./typeorm.ts"

type IsAny<T> = 0 extends 1 & T ? true : false

type ClosedKey<Key> = string extends Key ? never : Key

type PropertyOf<Entity> = ClosedKey<
  {
    [K in keyof Entity & string]-?: NonNullable<Entity[K]> extends (...args: never[]) => unknown ? never : K
  }[keyof Entity & string]
>

type LabeledField = { readonly _: { readonly brand: "Column" | "SQL.Aliased" } }

type LabeledKey<Fields> = ClosedKey<
  { [K in keyof Fields & string]: Fields[K] extends LabeledField ? K : never }[keyof Fields & string]
>

export type ColumnOf<Table> = Extract<
  IsAny<Table> extends true
    ? never
    : Table extends DrizzleTable
      ? ClosedKey<keyof Table["_"]["columns"]>
      : Table extends EntityClass<infer Entity>
        ? PropertyOf<Entity>
        : Table extends TableDefinition
          ? Table["columns"][number]
          : Table extends SqlTable
            ? string
            : never,
  string
>

type RowKey<Query> =
  IsAny<Query> extends true
    ? never
    : Query extends ScopedQuery<unknown, infer Key>
      ? IsAny<Key> extends true
        ? never
        : Key
      : Query extends string | PrismaQuery
        ? string
        : Query extends DrizzleQuery
          ? LabeledKey<Query["_"]["selectedFields"]>
          : Query extends { getMany(): Promise<(infer Entity)[]> }
            ? PropertyOf<Entity>
            : never

type Receiver<Query> = Query extends unknown ? (key: RowKey<Query>) => void : never

export type OutputKey<Query> = Extract<
  Receiver<Query> extends (key: infer Key) => void ? Key : never,
  string
>
