export interface DrizzleTable {
  readonly _: {
    readonly brand: "Table"
    readonly config: { readonly dialect: "pg" }
    readonly columns: object
  }
}

export interface DrizzleQuery {
  readonly _: {
    readonly dialect: "pg"
    readonly selectMode: "partial" | "single" | "multiple"
    readonly selectedFields: unknown
  }
  toSQL(): { sql: string; params: unknown[] }
}
