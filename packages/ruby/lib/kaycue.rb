# frozen_string_literal: true

require_relative "kaycue/version"
require_relative "kaycue/core"
require_relative "kaycue/query_text"
require_relative "kaycue/wire"

# Lets an application's users query its database in Kusto Query Language (KQL).
#
# Start with KayCue::Schema. All positions are ranges of string indexes, so `query[span]` is the
# text that a span refers to.
module KayCue
  # The application made a mistake in the schema or the access rules. Do not show this to users.
  class ConfigError < StandardError; end

  # The user's query has errors.
  class KqlError < StandardError
    # An array of Diagnostic objects.
    attr_reader :diagnostics

    def initialize(diagnostics)
      @diagnostics = diagnostics
      super(diagnostics.map(&:message).join("\n"))
    end
  end

  # An error in a query. `code` is a stable identifier, such as "unknown_column". `message` is an
  # explanation for the person who wrote the query. `span` is the range to underline.
  Diagnostic = Data.define(:code, :message, :span)

  # A result column. `type` is "bool", "long", "real", "string", "datetime", "timespan" (a
  # whole number of microseconds), or "dynamic" (JSON text).
  Column = Data.define(:name, :type)

  # A translated query. `params` holds the values to bind, in order. `columns` is an array of Column objects.
  #
  # `key` is the Column that identifies the table row behind each result row. The database returns it as one
  # more column after `columns`, and the user did not ask for it, so do not show it. Its name can differ
  # between queries. It is nil if the table has no `key`, and after `summarize`, `distinct`, and `count`.
  CompiledQuery = Data.define(:sql, :params, :columns, :key)

  # Suggestions for the cursor position. `replace` is the range that the chosen item replaces.
  Completions = Data.define(:replace, :items)

  # A suggestion. `insert_text` is the text to insert, which has quotes if the name needs them. `kind` is
  # "table", "column", "operator", "function", "aggregate", or "keyword".
  CompletionItem = Data.define(:label, :insert_text, :kind, :detail, :documentation)

  # A description of the word at `span`.
  Hover = Data.define(:span, :title, :documentation)

  # Holds the schema. Create one when the application starts, and reuse it. Threads can share it.
  class Schema
    # `tables` describes each table by its KQL name:
    #
    # - `columns` lists the columns and their types: bool, long, real, string, datetime, or
    #   dynamic, which is JSON. The
    #   names must match the database exactly. A datetime or timespan that the database stores as an
    #   integer needs a hash with its unit: seconds, milliseconds, or microseconds. For a datetime, the
    #   number counts from 1970-01-01 UTC. The hash can also have a `source`, which is the column's
    #   name in the database. Access rules always use the KQL name. For a dynamic column, it can have
    #   `paths`, which lists paths that the values usually have and their types, such as
    #   `{ "exit.code" => :long, "items[0].id" => :long }`. An index stands for every element. This only
    #   helps `complete` and `hover`, and changes no query. A bool that the database stores as the text
    #   `true` or `false` needs `{ type: :bool, storage: :text }`.
    # - `source` is the name in the database, such as `["public", "events"]`. The default is the
    #   table's KQL name.
    # - `key` is the column that identifies a row, such as `:id`. Results then have its value for every row,
    #   even if the query drops the column. An access rule cannot hide it.
    #
    #   KayCue::Schema.new(tables: {
    #     Events: { source: ["public", "events"], columns: { tenant_id: :long, level: :string } },
    #     Calls: { columns: { duration: { type: :timespan, unit: :milliseconds, source: :duration_ms } } },
    #   })
    def initialize(tables:)
      @core = Core.new(Wire.tables(tables))
    end

    NO_LIMIT = Object.new.freeze
    private_constant :NO_LIMIT

    # Applies one user's access rules. This is cheap enough to call for each request.
    #
    # `tables` lists the tables that the user can query. Every other table looks as if it does not
    # exist. Each table needs exactly one of these options:
    #
    # - `where` lists conditions that every row must meet. An array matches any of its values, and an
    #   empty array matches no rows.
    # - `all_rows: true` allows every row.
    #
    # `hide` lists columns that the user cannot see. `where` can still use them.
    #
    # `max_rows` is the most rows that any query can return. Leave it out for no limit.
    #
    #   schema.for_user(tables: { Events: { where: { tenant_id: 42 }, hide: [:tenant_id] } }, max_rows: 1000)
    def for_user(tables:, max_rows: NO_LIMIT)
      if NO_LIMIT.equal?(max_rows)
        max_rows = nil
      elsif !(Integer === max_rows && max_rows.between?(0, 0xffff_ffff))
        # This includes nil, which could be a limit that is missing by mistake.
        raise ConfigError, "'max_rows' must be a non-negative Integer. Leave it out for no limit."
      end
      access = Wire.access(tables)
      @core.call(method: "checkAccess", access:)
      UserQueries.new(@core, access, max_rows)
    end

    # The statement that must run once on each new database connection. For SQLite, it does nothing.
    def session_setup(dialect)
      @core.call(method: "sessionSetup", dialect: Wire.name_text(dialect, "The dialect"))["sql"]
    end
  end

  # Translates and analyzes the queries of one user. Schema#for_user creates it. Threads can share it.
  class UserQueries
    def initialize(core, access, max_rows) # :nodoc:
      @core = core
      @access = access
      @max_rows = max_rows
    end

    # Translates a query for "postgres", "mysql", or "sqlite". Raises a KqlError if the query has errors.
    def compile(query, dialect)
      query = QueryText.new(query)
      dialect = Wire.name_text(dialect, "The dialect")
      result = call("compile", query, dialect:, maxRows: @max_rows)
      raise KqlError, diagnostics(query, result) if result.key?("diagnostics")

      key = result["key"]
      CompiledQuery.new(
        sql: result["sql"],
        params: result["params"].map { |param| Hash === param ? Integer(param.fetch("bigInt"), 10) : param },
        columns: result["columns"].map { |column| Column.new(name: column["name"], type: column["type"]) },
        key: key && Column.new(name: key["name"], type: key["type"]),
      )
    end

    # Returns the errors in a query, or an empty array.
    def check(query)
      query = QueryText.new(query)
      diagnostics(query, call("check", query))
    end

    # Suggests what can be typed at a string index.
    def complete(query, offset)
      query = QueryText.new(query)
      result = call("complete", query, offset: query.position(offset))
      items = result["items"].map do |item|
        CompletionItem.new(
          label: item["label"],
          insert_text: item["insertText"],
          kind: item["kind"],
          detail: item["detail"],
          documentation: item["documentation"],
        )
      end
      Completions.new(replace: query.range(result["replace"]), items:)
    end

    # Describes the word at a string index, or returns nil.
    def hover(query, offset)
      query = QueryText.new(query)
      hover = call("hover", query, offset: query.position(offset))["hover"]
      return unless hover

      Hover.new(span: query.range(hover["span"]), title: hover["title"], documentation: hover["documentation"])
    end

    private

    def call(method, query, **fields)
      @core.call(method:, access: @access, query: query.text, **fields)
    end

    def diagnostics(query, result)
      result["diagnostics"].map do |found|
        Diagnostic.new(code: found["code"], message: found["message"], span: query.range(found["span"]))
      end
    end
  end
end
