export type Dialect = "postgres" | "mysql" | "sqlite";
export type ColumnType = "bool" | "long" | "real" | "string" | "datetime" | "dynamic";
/** The unit of a datetime or timespan that the database stores as an integer. */
export type TimeUnit = "seconds" | "milliseconds" | "microseconds";
export type FilterValue = boolean | number | bigint | string;

/**
 * A column with the database's own type for its KQL type, or a datetime or timespan that the database stores as an
 * integer number of units. For a datetime, the number counts from 1970-01-01 UTC. A timespan always needs a unit.
 * A bool that the database stores as the text `true` or `false` needs `storage: "text"`.
 *
 * `source` is the column's name in the database, if it differs from its KQL name. Access rules use the KQL name.
 */
export type ColumnDefinition =
  | ColumnType
  | { type: ColumnType; unit?: never; storage?: never; source?: string }
  | { type: "bool"; unit?: never; storage: "text"; source?: string }
  | {
      type: "dynamic";
      unit?: never;
      storage?: never;
      source?: string;
      /**
       * Paths that the values usually have, and their types, such as `{ "exit.code": "long", "items[0].id": "long" }`.
       * An index stands for every element. This only helps `complete` and `hover`, and changes no query.
       */
      paths?: Record<string, ColumnType | "timespan">;
    }
  | { type: "datetime" | "timespan"; unit: TimeUnit; storage?: never; source?: string };

export interface TableDefinition {
  /** The name in the database, such as `["public", "events"]`. The default is the table's KQL name. */
  source?: string | string[];
  /** The columns and their types. Without a `source`, the name must match the database exactly. */
  columns: Record<string, ColumnDefinition>;
  /**
   * The column that identifies a row, such as `id`. Results then have its value for every row, even if the query drops
   * the column. An access rule cannot hide it.
   */
  key?: string;
}

/** What one user may read in one table. */
export type AccessRule = {
  /** Columns that the user cannot see. `where` can still use them. */
  hide?: string[];
} & (
  | {
      /** Every condition must match. An array matches any of its values, and an empty array matches no rows. */
      where: Record<string, FilterValue | FilterValue[]>;
      allRows?: never;
    }
  | {
      /** Allows every row. */
      allRows: true;
      where?: never;
    }
);

export interface UserOptions {
  /** The tables that the user can query. Every other table looks as if it does not exist. */
  tables: Record<string, AccessRule>;
  /** The most rows that any query can return. */
  maxRows?: number;
}

/** A range of string indexes, from `start` up to but not including `end`. */
export interface Span {
  start: number;
  end: number;
}

export interface Diagnostic {
  /** A stable identifier, such as `unknown_column`. */
  code: string;
  /** An explanation for the person who wrote the query. */
  message: string;
  span: Span;
}

export interface CompiledQuery {
  sql: string;
  /** The values to bind, in order. Integers are bigint values. */
  params: (boolean | number | bigint | string)[];
  /** The result columns. A timespan is a whole number of microseconds, and a dynamic is JSON text. */
  columns: ResultColumn[];
  /**
   * The column that identifies the table row behind each result row. The database returns it as one more column after
   * `columns`, and the user did not ask for it, so do not show it. Its name can differ between queries. It is null if the
   * table has no `key`, and after `summarize`, `distinct`, and `count`.
   */
  key: ResultColumn | null;
}

export interface ResultColumn {
  name: string;
  type: ColumnType | "timespan";
}

export interface CompletionItem {
  label: string;
  /** The text to insert, which has quotes if the name needs them. */
  insertText: string;
  kind: "table" | "column" | "operator" | "function" | "aggregate" | "keyword";
  detail: string;
  documentation: string;
}

export interface Completions {
  /** The text that the chosen item replaces. */
  replace: Span;
  items: CompletionItem[];
}

export interface Hover {
  span: Span;
  title: string;
  documentation: string;
}

/** The application made a mistake in the schema or the access rules. Do not show this to users. */
export class KayCueConfigError extends Error {}

/** The user's query has errors. */
export class KqlError extends Error {
  readonly diagnostics: Diagnostic[];
}

/** Translates and analyzes the queries of one user. */
export interface UserQueries {
  /** Translates a query. Throws a {@link KqlError} if the query has errors. */
  compile(query: string, dialect: Dialect): CompiledQuery;
  /** Returns the errors in a query, or an empty array. */
  check(query: string): Diagnostic[];
  /** Suggests what can be typed at a string index. */
  complete(query: string, offset: number): Completions;
  /** Describes the word at a string index. */
  hover(query: string, offset: number): Hover | null;
}

/** Holds the schema. Create one when the application starts, and reuse it. */
export class KayCue {
  constructor(options: { tables: Record<string, TableDefinition> });
  /** Applies one user's access rules. This is cheap enough to call for each request. */
  forUser(options: UserOptions): UserQueries;
  /** The statement that must run once on each new database connection. For SQLite, it does nothing. */
  sessionSetup(dialect: Dialect): string;
}
