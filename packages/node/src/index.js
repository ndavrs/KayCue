import { readFileSync } from "node:fs";

let compiledModule;

/** Compiles the WebAssembly file once and shares it between all instances. */
function wasmModule() {
  compiledModule ??= new WebAssembly.Module(readFileSync(new URL("./kaycue.wasm", import.meta.url)));
  return compiledModule;
}

export class KayCueConfigError extends Error {
  name = "KayCueConfigError";
}

export class KqlError extends Error {
  name = "KqlError";

  constructor(diagnostics) {
    super(diagnostics.map((d) => d.message).join("\n"));
    this.diagnostics = diagnostics;
  }
}

function isPlainObject(value) {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * Rejects misspelled options. Ignoring them would be dangerous, because `{ wehre: ... }`
 * would silently remove a row filter.
 */
function checkOptions(value, allowed, what) {
  if (!isPlainObject(value)) {
    throw new KayCueConfigError(`${what} must be an object.`);
  }
  for (const key of Object.keys(value)) {
    if (!allowed.includes(key)) {
      throw new KayCueConfigError(`${what} has the unknown option '${key}'. Use ${allowed.join(", ")}.`);
    }
  }
}

function wireValue(value, what) {
  switch (typeof value) {
    case "boolean":
      return { bool: value };
    case "string":
      return { string: value };
    case "bigint":
      return { bigInt: value.toString() };
    case "number":
      if (Number.isFinite(value)) {
        return { number: value };
      }
  }
  // This includes undefined and null, which often mean that a user has no tenant.
  throw new KayCueConfigError(`${what} must be a boolean, finite number, bigint, or string, but it is ${String(value)}.`);
}

function wireAccess(tables) {
  if (!isPlainObject(tables)) {
    throw new KayCueConfigError("'tables' must be an object that names the tables the user can query.");
  }
  return Object.entries(tables).map(([table, rule]) => {
    const what = `The access rule for '${table}'`;
    checkOptions(rule, ["where", "allRows", "hide"], what);
    const { where, allRows, hide = [] } = rule;
    if (!Array.isArray(hide) || hide.some((c) => typeof c !== "string")) {
      throw new KayCueConfigError(`${what}: 'hide' must be an array of column names.`);
    }
    if (allRows === true && !("where" in rule)) {
      return { table, rows: "all", hide: [...hide] };
    }
    if ("allRows" in rule || !isPlainObject(where) || Object.keys(where).length === 0) {
      throw new KayCueConfigError(`${what} needs either 'where' with at least one column, or 'allRows: true'.`);
    }
    const filters = Object.entries(where).map(([column, value]) => {
      const convert = (v) => wireValue(v, `${what}: '${column}'`);
      return { column, test: Array.isArray(value) ? { in: Array.from(value, convert) } : { equals: convert(value) } };
    });
    return { table, rows: { where: filters }, hide: [...hide] };
  });
}

/** A column is the name of its type, or an object that can also have a unit, a storage, a source, and known paths. */
function wireColumn(name, column, table) {
  if (typeof column === "string") {
    return [name, column];
  }
  const what = `The column '${name}' of the table '${table}'`;
  checkOptions(column, ["type", "unit", "storage", "source", "paths"], what);
  const { type, ...options } = column;
  if (typeof type !== "string") {
    throw new KayCueConfigError(`${what} needs a 'type'.`);
  }
  if ("paths" in options) {
    if (!isPlainObject(options.paths) || Object.values(options.paths).some((t) => typeof t !== "string")) {
      throw new KayCueConfigError(`${what}: 'paths' must be an object that names the type of each path.`);
    }
    options.paths = Object.entries(options.paths);
  }
  for (const [option, value] of Object.entries(options)) {
    // JSON would silently drop an undefined value.
    if (option !== "paths" && typeof value !== "string") {
      throw new KayCueConfigError(`${what}: '${option}' must be a string, but it is ${String(value)}.`);
    }
  }
  return Object.keys(options).length === 0 ? [name, type] : [name, type, options];
}

function wireTables(tables) {
  if (!isPlainObject(tables)) {
    throw new KayCueConfigError("'tables' must be an object.");
  }
  return Object.entries(tables).map(([name, table]) => {
    checkOptions(table, ["source", "columns", "key"], `The table '${name}'`);
    const { source = [name], columns } = table;
    if (!isPlainObject(columns)) {
      throw new KayCueConfigError(`The table '${name}' needs 'columns'.`);
    }
    if ("key" in table && typeof table.key !== "string") {
      throw new KayCueConfigError(`The table '${name}': 'key' must be the name of a column.`);
    }
    return {
      name,
      source: Array.isArray(source) ? source : [source],
      columns: Object.entries(columns).map(([column, definition]) => wireColumn(column, definition, name)),
      ...("key" in table && { key: table.key }),
    };
  });
}

function checkQuery(query) {
  if (typeof query !== "string") {
    throw new TypeError("The query must be a string.");
  }
  // Half of a surrogate pair is not valid text. Replacing it keeps all offsets the same.
  return query.toWellFormed();
}

function checkOffset(offset) {
  if (!Number.isInteger(offset) || offset < 0) {
    throw new TypeError("The offset must be a non-negative integer.");
  }
  return Math.min(offset, 0xffffffff);
}

export class KayCue {
  #tables;
  #exports;

  constructor(options) {
    checkOptions(options, ["tables"], "The KayCue options");
    this.#tables = wireTables(options.tables);
    this.#start();
  }

  /** Each KayCue object has its own WebAssembly instance, which holds the schema. */
  #start() {
    this.#exports = new WebAssembly.Instance(wasmModule()).exports;
    this.#call({ method: "setSchema", tables: this.#tables });
  }

  #call(request) {
    if (!this.#exports) {
      this.#start();
    }
    const wasm = this.#exports;
    let response;
    try {
      const bytes = new TextEncoder().encode(JSON.stringify(request));
      const address = wasm.kaycue_reserve(bytes.length) >>> 0;
      new Uint8Array(wasm.memory.buffer, address, bytes.length).set(bytes);
      const length = wasm.kaycue_call() >>> 0;
      const result = new Uint8Array(wasm.memory.buffer, wasm.kaycue_response() >>> 0, length);
      response = JSON.parse(new TextDecoder().decode(result));
    } catch (error) {
      // After a crash, the state of the instance is unknown. The next call starts a new one.
      this.#exports = undefined;
      throw error;
    }
    if (response.configError !== undefined) {
      throw new KayCueConfigError(response.configError);
    }
    return response;
  }

  forUser(options) {
    checkOptions(options, ["tables", "maxRows"], "The user options");
    const access = wireAccess(options.tables);
    const { maxRows } = options;
    if (maxRows !== undefined && !(Number.isInteger(maxRows) && maxRows >= 0 && maxRows <= 0xffffffff)) {
      throw new KayCueConfigError("'maxRows' must be a non-negative integer.");
    }
    this.#call({ method: "checkAccess", access });
    return new UserQueries((request) => this.#call({ ...request, access }), maxRows);
  }

  sessionSetup(dialect) {
    return this.#call({ method: "sessionSetup", dialect: String(dialect) }).sql;
  }
}

class UserQueries {
  #call;
  #maxRows;

  constructor(call, maxRows) {
    this.#call = call;
    this.#maxRows = maxRows;
  }

  compile(query, dialect) {
    const result = this.#call({
      method: "compile",
      query: checkQuery(query),
      dialect: String(dialect),
      maxRows: this.#maxRows ?? null,
    });
    if (result.diagnostics) {
      throw new KqlError(result.diagnostics);
    }
    const params = result.params.map((p) => (typeof p === "object" ? BigInt(p.bigInt) : p));
    return { sql: result.sql, params, columns: result.columns, key: result.key };
  }

  check(query) {
    return this.#call({ method: "check", query: checkQuery(query) }).diagnostics;
  }

  complete(query, offset) {
    return this.#call({ method: "complete", query: checkQuery(query), offset: checkOffset(offset) });
  }

  hover(query, offset) {
    return this.#call({ method: "hover", query: checkQuery(query), offset: checkOffset(offset) }).hover;
  }
}
