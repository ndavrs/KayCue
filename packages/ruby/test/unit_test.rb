# frozen_string_literal: true

require "bigdecimal"
require "date"
require "delegate"
require "minitest/autorun"
require "set"
require "timeout"
require "kaycue"

class UnitTest < Minitest::Test
  SCHEMA = KayCue::Schema.new(
    tables: {
      Events: {
        source: %w[app events],
        columns: { tenant: :long, id: :long, name: :string, ts: :datetime, v: :real, ok: :bool },
      },
      Secrets: { columns: { key: "string" } },
    },
  )
  ACCESS = { Events: { where: { tenant: 42 }, hide: [:tenant] } }.freeze

  def user = @user ||= SCHEMA.for_user(tables: ACCESS)

  def assert_rejected(rule)
    assert_raises(KayCue::ConfigError, rule.inspect) { SCHEMA.for_user(tables: { Events: rule }) }
  end

  def params(where)
    SCHEMA.for_user(tables: { Events: { where: } }).compile("Events", "postgres").params
  end

  def test_compiles_a_query
    out = user.compile("Events | where id == 9007199254740993 and v > 1.5 and ok == true | project id", "postgres")
    assert_match(/^SELECT c1 AS "id" FROM .*"app"\."events".*\$4/, out.sql)
    assert_equal [42, 9_007_199_254_740_993, 1.5, true], out.params
    assert_equal [KayCue::Column.new(name: "id", type: "long")], out.columns
    assert_match(/`app`\.`events`.*\?/, user.compile("Events", :mysql).sql)
    # The sqlite3 gem cannot bind a Boolean, so it becomes an integer.
    assert_equal [42, 1], user.compile("Events | where ok == true", "sqlite").params
  end

  def test_keeps_integers_and_floats_apart
    out = user.compile("Events | where v == 3.0 or v == 1e300 or v == -0.0 or id == -9223372036854775807", "postgres")
    assert_equal [Integer, Float, Float, Float, Integer], out.params.map(&:class)
    assert_equal [42, 3.0, 1e300, 0.0, -9_223_372_036_854_775_807], out.params
  end

  def test_max_rows_limits_the_result
    assert_equal [42, 10], SCHEMA.for_user(tables: ACCESS, max_rows: 10).compile("Events", "mysql").params
    assert_equal [42, 0], SCHEMA.for_user(tables: ACCESS, max_rows: 0).compile("Events", "mysql").params
  end

  def test_reports_errors_with_string_indexes
    query = "Events | where name == '😀é' and nope == 1"
    error = assert_raises(KayCue::KqlError) { user.compile(query, "postgres") }
    assert_equal "unknown_column", error.diagnostics.first.code
    assert_equal "nope", query[error.diagnostics.first.span]
    assert_equal error.diagnostics.first.message, error.message
    assert_equal [], user.check("Events")
    assert_equal error.diagnostics, user.check(query)
    # A position at the end of the text.
    query = "Events | where name == '😀' and "
    assert_equal query.length, user.check(query).first.span.end
  end

  def test_completes_and_describes_words_after_an_emoji
    query = "Events | where name == '😀' and na"
    out = user.complete(query, query.length)
    assert_equal "na", query[out.replace]
    assert_equal [%w[name name column string]], out.items.map { |i| [i.label, i.insert_text, i.kind, i.detail] }
    # The cursor is before the word, so nothing before it is replaced.
    assert_empty query[user.complete(query, query.length - 2).replace]
    hover = user.hover("#{query}me", query.length)
    assert_equal "name: string", hover.title
    assert_equal "name", "#{query}me"[hover.span]
    assert_nil user.hover("Events | ", 100)
    assert_equal user.complete(query, query.length), user.complete(query, 2**70)
  end

  def test_hides_tables_without_a_rule_and_hidden_columns
    assert_equal "unknown_table", user.check("Secrets").first.code
    assert_equal "unknown_column", user.check("Events | project tenant").first.code
    assert_equal ["Events"], user.complete("", 0).items.map(&:label)
  end

  def test_a_mistake_in_an_access_rule_never_allows_more_rows
    [
      nil, false, true, [], {}, "all", :all_rows, [[:all_rows, true]], Struct.new(:all_rows).new(true),
      { where: nil }, { where: {} }, { where: [] }, { where: [[:tenant, 42]] }, { where: "tenant = 42" },
      { wehre: { tenant: 42 }, all_rows: true },
      { where: { tenant: 42 }, all_rows: true },
      { where: { tenant: 42 }, all_rows: false },
      { where: { tenant: 42 }, all_rows: nil },
      { where: { tenant: 42 }, "all_rows" => true },
      { where: nil, all_rows: true },
      { where: {}, all_rows: true },
      { where: { typo: 42 } },
      { where: { nil => 42 } },
      { where: { 1 => 42 } },
      { all_rows: nil }, { all_rows: false }, { all_rows: 1 }, { all_rows: "true" }, { all_rows: :true },
      { all_rows: SimpleDelegator.new(true) }, { allRows: true }, { all_rows: true, nil => 1 },
      { all_rows: true, hide: nil }, { all_rows: true, hide: "tenant" }, { all_rows: true, hide: :tenant },
      { all_rows: true, hide: [nil] }, { all_rows: true, hide: [1] }, { all_rows: true, hide: ["typo"] },
      { all_rows: true, hide: [["tenant"]] }, { all_rows: true, hide: { tenant: true } }, { hide: ["tenant"] },
    ].each { |rule| assert_rejected(rule) }

    assert_raises(KayCue::ConfigError) { SCHEMA.for_user(tables: { Typo: { all_rows: true } }) }
    [nil, [], "Events", [[:Events, { all_rows: true }]]].each do |tables|
      assert_raises(KayCue::ConfigError) { SCHEMA.for_user(tables:) }
    end
    assert_raises(ArgumentError) { SCHEMA.for_user }
    assert_raises(ArgumentError) { SCHEMA.for_user(tables: ACCESS, max_row: 1) }
    # A limit that is nil by mistake must not mean "no limit".
    [nil, -1, 1.0, "1", true, 2**32].each do |max_rows|
      assert_raises(KayCue::ConfigError) { SCHEMA.for_user(tables: ACCESS, max_rows:) }
    end
  end

  def test_rejects_unsupported_values
    [
      nil, [nil], [42, nil], [[42]], { equals: 42 }, "42", :"42", 1.5, 2.0**53, 2**63, -(2**63) - 1, [2**63], true,
      Float::NAN, Float::INFINITY, [-Float::INFINITY],
      1..5, (1..), Set[42], [42].each, [42].lazy, Object.new, Integer, -> { 42 }, SimpleDelegator.new(42),
      42r, 42i, BigDecimal("42"), Time.at(42), Date.new(2024, 1, 1), DateTime.new(2024, 1, 1),
    ].each { |value| assert_rejected({ where: { tenant: value } }) }
    # The core would accept a string here, so this tests the wrapper alone.
    [nil, :a, "\xff", "é".b, 1, true, ["a", :b], ["a", nil]].each { |value| assert_rejected({ where: { name: value } }) }
    [nil, 0, 1, "true", :true].each { |value| assert_rejected({ where: { ok: value } }) }
    [BigDecimal("1.5"), 3r / 2, "1.5"].each { |value| assert_rejected({ where: { v: value } }) }
  end

  def test_false_is_a_value
    assert_equal [false], params({ ok: false })
  end

  def test_accepts_symbol_and_string_keys_but_not_the_same_key_twice
    rule = { "where" => { "tenant" => 42 }, "hide" => ["tenant"] }
    assert_equal user.compile("Events", "mysql"), SCHEMA.for_user(tables: { "Events" => rule }).compile("Events", "mysql")

    assert_rejected({ where: { tenant: 1, "tenant" => 2 } })
    assert_rejected({ where: { tenant: 1 }, "where" => { id: 2 } })
    assert_rejected({ all_rows: true, "all_rows" => true })
    twice = {}.compare_by_identity
    twice[+"tenant"] = 1
    twice[+"tenant"] = 2
    assert_rejected({ where: twice })
    assert_raises(KayCue::ConfigError) do
      SCHEMA.for_user(tables: { Events: { where: { tenant: 1 } }, "Events" => { all_rows: true } })
    end
    # Two encodings of the same name.
    assert_rejected({ where: { tenant: 1, "tenant".encode("UTF-16LE") => 2 } })
  end

  def test_ignores_the_default_value_of_a_hash
    assert_rejected(Hash.new(true))
    assert_rejected(Hash.new { |hash, key| hash[key] = key == "all_rows" ? true : [] })
    hidden = Hash.new { ["typo"] }.merge!(where: { tenant: 1 })
    assert_equal [1], SCHEMA.for_user(tables: { Events: hidden }).compile("Events", "mysql").params
    nobody = SCHEMA.for_user(tables: Hash.new({ all_rows: true }))
    assert_equal "unknown_table", nobody.check("Events").first.code
  end

  def test_changing_the_options_later_does_not_change_the_access
    name = +"a"
    names = [name]
    column = +"tenant"
    rule = { where: { tenant: 42, name: names }, hide: [column] }
    queries = SCHEMA.for_user(tables: { Events: rule })
    name << "b"
    names << "c"
    column.replace("id")
    rule[:where][:tenant] = 7
    rule[:hide].clear
    rule[:all_rows] = true
    assert_equal [42, "a"], queries.compile("Events", "postgres").params
    assert_equal 1, queries.check("Events | project tenant").length
  end

  def test_the_result_can_change_without_effect_on_the_next_query
    first = user.compile("Events", "postgres")
    first.params.clear
    first.sql.clear
    assert_equal [42], user.compile("Events", "postgres").params
  end

  def test_row_filters_accept_lists_and_convert_numbers_to_the_type_of_the_column
    actual = params({ tenant: [1, 2.0], v: 3.0, ok: true, name: "a", id: 2**63 - 1 })
    assert_equal [1, 2, 3.0, true, "a", 2**63 - 1], actual
    # An Integer for a real column becomes a Float.
    assert_instance_of Float, params({ v: 3 }).first
    assert_equal [Integer, Integer, Float, TrueClass, String, Integer], actual.map(&:class)
    # A real cannot hold every large integer.
    assert_rejected({ where: { v: 2**53 + 1 } })
    assert_equal [], params({ tenant: [] })
    assert_match(/1 = 0/, SCHEMA.for_user(tables: { Events: { where: { tenant: [] } } }).compile("Events", "mysql").sql)
  end

  def test_converts_the_encoding_of_names_and_values
    assert_equal ["é😀"], params({ name: "é😀".encode("UTF-16BE") })
    assert_equal ["é"], params({ "name".b => "é".encode("ISO-8859-1") })
    assert_equal ["\n'\\"], params({ name: "\n'\\" })
    assert_equal Encoding::UTF_8, params({ name: "é".encode("ISO-8859-1") }).first.encoding
  end

  def test_rejects_an_invalid_schema
    [
      nil, [], { T: nil }, { T: {} }, { T: { columns: nil } }, { T: { columns: {} } }, { T: { columns: [] } },
      { T: { columns: [%i[a long]] } }, { T: { columns: { a: "integer" } } }, { T: { columns: { a: Integer } } },
      { T: { columns: { a: nil } } }, { T: { columns: { a: :long, "a" => :long } } },
      { T: { columns: { a: :long }, sorce: "t" } }, { T: { columns: { a: :long }, source: nil } },
      { T: { columns: { a: :long }, source: [] } }, { T: { columns: { a: :long }, source: [1] } },
      { T: { columns: { a: :long } }, "T" => { columns: { a: :long } } }, { nil => { columns: { a: :long } } },
      { T: { columns: { a: :long }, key: nil } }, { T: { columns: { a: :long }, key: [:a] } },
      { T: { columns: { a: :long }, key: :b } },
      { T: Hash.new({ a: :long }) }, { T: { columns: { a: { type: :long, source: :b }, b: :long } } },
      *[
        %i[datetime seconds], {}, { unit: :seconds }, { type: :datetime, units: :seconds }, { type: :datetime, unit: nil },
        { type: :datetime, unit: 1000 }, { type: :datetime, unit: :s }, { type: :timespan },
        { type: :bool, storage: nil }, { type: :bool, storage: :Text }, { type: :long, storage: :text },
        { type: :long, source: nil }, { type: :long, source: [:b] }, { type: :long, source: "" },
        { type: :dynamic, paths: nil }, { type: :dynamic, paths: [%i[b long]] }, { type: :dynamic, paths: { b: nil } },
        { type: :dynamic, paths: { b: :int } }, { type: :dynamic, paths: { "b c" => :long } }, { type: :long, paths: { b: :long } },
      ].map { |column| { T: { columns: { a: column } } } },
    ].each do |tables|
      assert_raises(KayCue::ConfigError, tables.inspect) { KayCue::Schema.new(tables:) }
    end
    assert_raises(ArgumentError) { KayCue::Schema.new }
  end

  def test_reads_datetimes_and_timespans_that_are_stored_as_integers
    ts = { type: :datetime, unit: :milliseconds }
    columns = { id: { type: :long }, ts:, "d" => { "type" => "timespan", "unit" => "seconds" } }
    calls = KayCue::Schema.new(tables: { Calls: { columns: } })
    ts[:unit] = :seconds
    query = calls.for_user(tables: { Calls: { all_rows: true } })
                 .compile("Calls | where ts > datetime(2024-01-01) and d > 1m", "sqlite")
    assert_equal [1_704_067_200_000, 60], query.params
    assert_equal %w[long datetime timespan], query.columns.map(&:type)
  end

  def test_reads_booleans_that_are_stored_as_text_and_carries_the_key
    columns = { id: :long, failed: { type: :bool, storage: :text } }
    runs = KayCue::Schema.new(tables: { Runs: { columns:, key: :id } })
    user = runs.for_user(tables: { Runs: { where: { failed: true } } })
    query = user.compile("Runs | project failed", "sqlite")
    assert_equal ["true"], query.params
    assert_equal [KayCue::Column.new(name: "failed", type: "bool")], query.columns
    assert_equal KayCue::Column.new(name: "kaycue_key", type: "long"), query.key
    assert_nil user.compile("Runs | count", "sqlite").key
    assert_raises(KayCue::ConfigError) { runs.for_user(tables: { Runs: { all_rows: true, hide: [:id] } }) }
  end

  def test_suggests_the_known_paths_of_a_dynamic_column
    paths = { command: :string, "exit.code" => :long, "['file-path']" => "string" }
    docs = KayCue::Schema.new(tables: { Docs: { columns: { input: { type: :dynamic, paths: } } } })
    paths.delete(:command)
    user = docs.for_user(tables: { Docs: { all_rows: true } })
    items = user.complete("Docs | where input.", 19).items.map { |i| [i.insert_text, i.detail] }
    assert_equal [%w[command string], %w[exit dynamic], ["['file-path']", "string"]], items
    assert_equal "code: long", user.hover("Docs | where input.exit.code", 25).title
  end

  def test_columns_can_have_another_name_in_the_database
    columns = { level: { type: :string, source: :severity }, ts: { type: :datetime, unit: :seconds, source: "created" } }
    calls = KayCue::Schema.new(tables: { Calls: { columns: } })
    query = calls.for_user(tables: { Calls: { where: { level: "error" } } })
                 .compile("Calls | where ts > datetime(2024-01-01)", "postgres")
    assert_equal %w[level ts], query.columns.map(&:name)
    assert_match(/t\."severity".*t\."created"/, query.sql)
    assert_raises(KayCue::ConfigError) { calls.for_user(tables: { Calls: { where: { severity: "error" } } }) }
  end

  def test_rejects_arguments_of_the_wrong_type
    [nil, :Events, 1, ["Events"]].each { |query| assert_raises(TypeError) { user.compile(query, "postgres") } }
    ["oracle", nil, 1, "Postgres"].each do |dialect|
      assert_raises(KayCue::ConfigError) { user.compile("Events", dialect) }
      assert_raises(KayCue::ConfigError) { SCHEMA.session_setup(dialect) }
    end
    [nil, 1.0, "1"].each { |offset| assert_raises(TypeError) { user.complete("Events", offset) } }
    assert_raises(ArgumentError) { user.complete("Events", -1) }
    assert_raises(ArgumentError) { user.hover("Events", -1) }
  end

  def test_invalid_text_does_not_move_positions
    ["\xff", "\xf0\x9f\x98", "\xed\xa0\x80", "a\xc3", "\xf0\x9f\x98\x80\xff"].each do |invalid|
      query = "Events | where name == '#{invalid}' and nope == 1"
      refute_predicate query, :valid_encoding?
      span = user.check(query).first.span
      assert_equal "nope", query[span], invalid.inspect
      assert_equal span, user.complete(query, span.end).replace
    end
  end

  def test_converts_the_encoding_of_a_query
    query = "Events | where name == 'é😀' and nope == 1"
    encoded = query.encode("UTF-16LE")
    assert_equal "nope", encoded[user.check(encoded).first.span].encode("UTF-8")
    assert_equal ["é"], user.compile("Events | where name == 'é'".encode("ISO-8859-1"), "mysql").params.drop(1)
    assert_equal [], user.check("Events".b)
    # The encoding is unknown or wrong, so any guess could change the meaning of the query.
    [query.b, "Events // \xff".dup.force_encoding("US-ASCII"), "\x00\xd8".dup.force_encoding("UTF-16LE")].each do |text|
      assert_raises(ArgumentError) { user.check(text) }
    end
  end

  def test_survives_unusual_text_and_keeps_schemas_separate
    refute_empty user.check("(" * 60_000)
    assert_equal "limit_exceeded", user.check("Events | where #{'(' * 60_000}").first.code
    assert_equal "limit_exceeded", user.check("é" * 1_000_000).first.code
    other = KayCue::Schema.new(tables: { Other: { columns: { a: :long } } })
    assert_equal [], other.for_user(tables: { Other: { all_rows: true } }).check("Other")
    assert_equal [], user.check("Events")
  end

  def test_the_deepest_queries_work_in_a_fiber
    queries = ["not(" * 30 + "ok" + ")" * 30, "(" * 30 + "ok" + ")" * 30, (["ok"] * 3000).join(" and ")]
    Fiber.new do
      queries.each { |query| assert_equal [42], user.compile("Events | where #{query}", "postgres").params }
    end.resume
  end

  def test_provides_the_session_setup_statements
    assert_equal "SET TIME ZONE 'UTC'", SCHEMA.session_setup("postgres")
    assert_equal "SET time_zone = '+00:00'", SCHEMA.session_setup(:mysql)
    assert_kind_of String, SCHEMA.session_setup("sqlite")
  end

  def test_threads_can_share_a_schema
    threads = 8.times.map do |tenant|
      Thread.new do
        own = SCHEMA.for_user(tables: { Events: { where: { tenant: } } })
        150.times.all? do |i|
          Thread.pass
          own.compile("Events | where id == #{i}", "postgres").params == [tenant, i] &&
            SCHEMA.for_user(tables: { Events: { where: { tenant: }, hide: ["id"] } }).check("Events | where id == 1").one?
        end
      end
    end
    assert_equal [true] * 8, threads.map(&:value)
  end

  # Replaces a function of the current instance, and returns the core object.
  def replace_run(schema)
    core = schema.instance_variable_get(:@core)
    instance = core.instance_variable_get(:@instance)
    original = instance.run
    instance.run = Object.new.tap { |fake| fake.define_singleton_method(:call) { yield original } }
    instance
  end

  def small_schema = KayCue::Schema.new(tables: { T: { columns: { a: :long } } })

  def test_starts_a_new_instance_after_a_crash
    schema = small_schema
    queries = schema.for_user(tables: { T: { where: { a: 1 } } })
    instance = schema.instance_variable_get(:@core).instance_variable_get(:@instance)
    # This request is larger than the memory, so it crashes the core, which stays unusable.
    assert_raises(Wasmtime::Trap) { instance.reserve.call(-1) }
    assert_raises(Wasmtime::Trap) { queries.check("T") }
    assert_equal [1], queries.compile("T", "postgres").params
    refute_same instance, schema.instance_variable_get(:@core).instance_variable_get(:@instance)
  end

  def test_starts_a_new_instance_after_an_interrupted_call
    schema = small_schema
    queries = schema.for_user(tables: { T: { where: { a: 1 } } })

    stopped = replace_run(schema) { Thread.current.kill }
    Thread.new { queries.check("T") }.join
    assert_equal [1], queries.compile("T", "postgres").params
    refute_same stopped, schema.instance_variable_get(:@core).instance_variable_get(:@instance)

    replace_run(schema) { sleep }
    assert_raises(Timeout::Error) { Timeout.timeout(0.05) { queries.check("T") } }
    assert_equal [1], queries.compile("T", "postgres").params

    replace_run(schema) { throw :stop }
    catch(:stop) { queries.check("T") }
    assert_equal [1], queries.compile("T", "postgres").params
  end

  def test_rejects_a_call_during_another_call
    schema = small_schema
    queries = schema.for_user(tables: { T: { where: { a: 1 } } })
    inner = nil
    replace_run(schema) do |original|
      inner = assert_raises(ThreadError) { queries.check("(") }
      original.call
    end
    assert_equal [1], queries.compile("T", "postgres").params
    refute_nil inner
  end

  def test_works_after_a_fork
    skip "This platform has no fork." unless Process.respond_to?(:fork)
    reader, writer = IO.pipe
    pid = fork do
      reader.close
      new_schema = small_schema.for_user(tables: { T: { where: { a: 7 } } })
      writer.write([user.compile("Events", "mysql").params, new_schema.compile("T", "mysql").params].inspect)
      writer.close
      exit!(0)
    end
    writer.close
    assert_equal "[[42], [7]]", reader.read
    Process.wait(pid)
  end

  def test_a_frozen_schema_works
    schema = small_schema.freeze
    assert_equal [], schema.for_user(tables: { T: { all_rows: true } }).freeze.check("T")
    assert_equal [], schema.dup.for_user(tables: { T: { all_rows: true } }).check("T")
  end
end
