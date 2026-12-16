const MODELED_TYPES: ReadonlyMap<string, string> = new Map([
  ["smallint", "int"],
  ["integer", "int"],
  ["bigint", "int"],
  ["int", "int"],
  ["int2", "int"],
  ["int4", "int"],
  ["int8", "int"],
  ["smallserial", "int"],
  ["serial", "int"],
  ["bigserial", "int"],
  ["boolean", "bool"],
  ["bool", "bool"],
  ["text", "text"],
  ["varchar", "text"],
  ["character varying", "text"],
  ["date", "date"],
  ["timestamp", "timestamp"],
  ["timestamp without time zone", "timestamp"],
  ["timestamptz", "timestamptz"],
  ["timestamp with time zone", "timestamptz"],
  ["numeric", "numeric"],
  ["decimal", "numeric"],
])

export function modeledType(declared: string): string {
  const modifiers = /\s*\([^)]*\)/.exec(declared)?.[0] ?? ""
  const type = MODELED_TYPES.get(declared.replace(modifiers, "")) ?? "opaque"
  return type === "numeric" ? type + modifiers.replaceAll(" ", "") : type
}
