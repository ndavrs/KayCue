# frozen_string_literal: true

# Runs the cases that every language wrapper shares through this gem's public API.
# Each case is a message to the core and its response, as described in PROTOCOL.md.
require "json"
require "minitest/autorun"
require "kaycue"

class CasesTest < Minitest::Test
  FILE = JSON.parse(File.read(File.expand_path("../../../crates/kaycue-wasm/cases.json", __dir__), encoding: "UTF-8"))

  def self.schema(tables)
    KayCue::Schema.new(tables: tables.to_h { |t| [t["name"], { **t.except("name"), "columns" => columns(t["columns"]) }] })
  end

  def self.column_options(options) = options.to_h { |key, value| [key, key == "paths" ? value.to_h : value] }

  def self.columns(columns)
    columns.to_h { |name, type, options| [name, options ? { "type" => type, **column_options(options) } : type] }
  end

  SHARED = schema(FILE["tables"])

  # Ruby's JSON parser reads {"number": 3} as an Integer, but the wrapper sends an Integer as a bigInt.
  def value(wire)
    return Integer(wire["bigInt"]) if wire.key?("bigInt")

    wire.key?("number") ? Float(wire["number"]) : wire.values.first
  end

  def rule(access)
    return { all_rows: true, hide: access["hide"] } if access["rows"] == "all"

    where = access["rows"]["where"].to_h do |filter|
      test = filter["test"]
      [filter["column"], test.key?("in") ? test["in"].map { |v| value(v) } : value(test["equals"])]
    end
    { where:, hide: access["hide"] }
  end

  # The cases use only these texts with positions, in which one character takes two UTF-16 units.
  def span(range, query)
    { "start" => units(query, range.begin), "end" => units(query, range.end) }
  end

  def units(query, index) = query[0...index].encode("UTF-16LE").bytesize / 2

  def index(query, units) = query.encode("UTF-16LE").byteslice(0, units * 2).length

  def diagnostics(found, query)
    { "diagnostics" => found.map { |d| { "code" => d.code, "message" => d.message, "span" => span(d.span, query) } } }
  end

  def send_request(request)
    query, dialect = request.values_at("query", "dialect")
    case request["method"]
    when "setSchema" then return self.class.schema(request["tables"])
    when "sessionSetup" then return { "sql" => SHARED.session_setup(dialect) }
    end
    limit = request["maxRows"] ? { max_rows: request["maxRows"] } : {}
    user = SHARED.for_user(tables: request["access"].to_h { |access| [access["table"], rule(access)] }, **limit)
    case request["method"]
    when "checkAccess" then {}
    when "compile"
      out = user.compile(query, dialect)
      params = out.params.map { |param| Integer === param ? { "bigInt" => param.to_s } : param }
      { "sql" => out.sql, "params" => params, "columns" => out.columns.map { |c| c.to_h.transform_keys(&:to_s) },
        "key" => out.key&.to_h&.transform_keys(&:to_s) }
    when "check" then diagnostics(user.check(query), query)
    when "complete"
      out = user.complete(query, index(query, request["offset"]))
      items = out.items.map do |item|
        item.to_h.to_h { |key, value| [key == :insert_text ? "insertText" : key.to_s, value] }
      end
      { "replace" => span(out.replace, query), "items" => items }
    when "hover"
      hover = user.hover(query, index(query, request["offset"]))
      { "hover" => hover && { "span" => span(hover.span, query), "title" => hover.title,
                              "documentation" => hover.documentation } }
    else raise "This test does not support the method '#{request['method']}'."
    end
  end

  FILE["cases"].each do |test_case|
    name, request, response = test_case.values_at("name", "request", "response")
    define_method("test_#{name}") do
      if response["configError"]
        error = assert_raises(KayCue::ConfigError) { send_request(request) }
        # An empty 'where' and an unknown option are rejected before they reach the core.
        unless error.message.match?(/needs either 'where'|has the unknown option/)
          assert_equal response["configError"], error.message
        end
      elsif request["method"] == "compile" && response["diagnostics"]
        error = assert_raises(KayCue::KqlError) { send_request(request) }
        assert_equal response, diagnostics(error.diagnostics, request["query"])
      elsif request["method"] == "setSchema"
        flunk "The core accepts this schema, but this test compares only errors."
      else
        actual = send_request(request)
        assert_equal response, actual
        # In Ruby, 3 == 3.0, but a database driver treats them differently.
        assert_equal response["params"].map(&:class), actual["params"].map(&:class) if response["params"]
      end
    end
  end

  def test_there_are_cases
    refute_empty FILE["cases"]
  end
end
