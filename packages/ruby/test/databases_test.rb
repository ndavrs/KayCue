# frozen_string_literal: true

# Checks that the real drivers accept KayCue's parameters. The SQL itself is tested in
# crates/kaycue-db-tests, which uses the same environment variables.
require "json"
require "minitest/autorun"
require "time"
require "kaycue"
require_relative "../examples/database"

class DatabasesTest < Minitest::Test
  LARGE = 9_007_199_254_740_993
  LARGEST = (2**63) - 1
  SCHEMA = KayCue::Schema.new(
    tables: {
      T: { source: "kaycue_ruby_test", columns: { id: :long, name: :string, ts: :datetime, v: :real, ok: :bool } },
      J: { source: "kaycue_ruby_test", columns: { id: :long, j: :dynamic } },
    },
  )

  def test_sqlite = check("sqlite::memory:")
  def test_postgres = check(url("KAYCUE_POSTGRES_URL"))
  def test_mysql = check(url("KAYCUE_MYSQL_URL"))

  def test_active_record_with_sqlite = check_active_record("sqlite3::memory:", {}, "sqlite")

  def test_active_record_with_postgres
    # Active Record already sets the time zone of Postgres to UTC.
    check_active_record(url("KAYCUE_POSTGRES_URL"), { statement_timeout: 5000 }, "postgres")
  end

  def test_active_record_with_mysql
    # The adapter for the mysql2 gem has the same name as the gem.
    url = url("KAYCUE_MYSQL_URL").sub(/\Amysql:/, "mysql2:")
    check_active_record(url, { time_zone: "+00:00", max_execution_time: 5000 }, "mysql")
  end

  def check_active_record(url, variables, dialect)
    require "active_record"
    record = Class.new(ActiveRecord::Base) { self.abstract_class = true }
    self.class.const_set("#{dialect.capitalize}Record", record)
    record.establish_connection(url:, variables:)
    record.with_connection do |connection|
      if dialect == "mysql"
        assert_equal ["SET time_zone = '+00:00'", "+00:00"],
                     [SCHEMA.session_setup("mysql"), connection.select_value("SELECT @@SESSION.time_zone")]
      elsif dialect == "postgres"
        assert_equal ["SET TIME ZONE 'UTC'", "UTC"],
                     [SCHEMA.session_setup("postgres"), connection.select_value("SHOW TIME ZONE")]
      end
      timestamp = { "postgres" => "timestamptz", "mysql" => "datetime(6)", "sqlite" => "text" }[dialect]
      connection.execute("DROP TABLE IF EXISTS kaycue_ruby_test")
      connection.execute("CREATE TABLE kaycue_ruby_test " \
                         "(id bigint, name varchar(20), ts #{timestamp}, v double precision, ok boolean)")
      connection.execute("INSERT INTO kaycue_ruby_test VALUES (1, 'a', '2024-01-01 10:00:00', 0.1, true), " \
                         "(#{LARGE}, 'é😀', '2024-01-01 11:00:00', 1e300, true)")
      query = user.compile("T | where v == 1e300 and ok == true and name == 'é😀' and ts > datetime(2024-01-01)", dialect)
      rows = connection.select_all(query.sql, "KQL", query.params).to_a
      assert_equal [[LARGE, 1e300]], rows.map { |row| row.values_at("id", "v") }
      assert_equal Time.utc(2024, 1, 1, 11), dialect == "sqlite" ? Time.iso8601(rows[0]["ts"]) : rows[0]["ts"]
    ensure
      connection.execute("DROP TABLE IF EXISTS kaycue_ruby_test")
    end
  ensure
    record&.remove_connection
  end

  def url(variable)
    ENV.fetch(variable) { flunk "Set #{variable} to run this test." }
  end

  def check(url)
    # A different local time zone shows whether datetimes are read as UTC.
    zone = ENV["TZ"]
    ENV["TZ"] = "Asia/Kolkata"
    @db = open_database(url, SCHEMA)
    timestamp = { "postgres" => "timestamptz", "mysql" => "datetime(6)", "sqlite" => "text" }[@db.dialect]
    @db.execute("DROP TABLE IF EXISTS kaycue_ruby_test")
    @db.execute("CREATE TABLE kaycue_ruby_test " \
                "(id bigint, name varchar(20), ts #{timestamp}, v double precision, ok boolean)")
    @db.execute("INSERT INTO kaycue_ruby_test VALUES (1, 'a', '2024-01-01 10:00:00.123456', 0.1, true), " \
                "(2, 'é😀', '2024-01-01 11:00:00', 1e300, false), (#{LARGE}, 'A', NULL, NULL, NULL), " \
                "(3, 'b', NULL, 1, true), (#{LARGEST}, 'c', NULL, 3, false)")
    check_parameters
    check_results
    check_json
  ensure
    if @db
      @db.execute("DROP TABLE IF EXISTS kaycue_ruby_test")
      @db.close
    end
    ENV["TZ"] = zone
  end

  def user(where = { id: [1, 2, LARGE, LARGEST] })
    SCHEMA.for_user(tables: { T: { where: }, J: { all_rows: true } }, max_rows: 100)
  end

  def run_kql(query, user = self.user) = @db.run(user.compile(query, @db.dialect))

  def ids(...) = run_kql(...).map { |row| row["id"] }

  def check_parameters
    assert_equal [1, 2, LARGE, LARGEST], ids("T | sort by id asc")
    assert_equal [LARGE], ids("T | where id == #{LARGE}")
    assert_equal [LARGEST], ids("T | where id == #{LARGEST}")
    assert_equal [1], ids("T | where v == 0.1 and ok == true")
    assert_equal [2], ids("T | where v == 1e300 and ok == false")
    # A Float that is a whole number stays a Float.
    assert_equal [LARGEST], ids("T | where v == 3.0")
    assert_equal [0.5], run_kql("T | where id == 1 | extend x = 1.0 / 2.0 | project x").map { |row| row["x"] }
    assert_equal [2], ids("T | where name == 'é😀'")
    assert_equal [1], ids("T | where name =~ 'a' | sort by id asc | take 1")
    assert_equal [2], ids("T | where ts between (datetime(2024-01-01T10:30:00Z) .. 1h)")
    # Many parameters, so that a mistake in their order would show.
    assert_equal [1], ids("T | where id > 0 and name in ('x', 'a') and v < 0.2 and ok == true | top 5 by id | take 3")

    # Every type of filter value.
    assert_equal [2], ids("T", user({ name: ["é😀", "x"], ok: false, v: 1e300, id: 2 }))
    assert_equal [], ids("T", user({ id: [] }))
  end

  def check_json
    @db.execute("ALTER TABLE kaycue_ruby_test ADD COLUMN j json")
    @db.execute(%q(UPDATE kaycue_ruby_test SET j = '{"é k": "😀", "n": [5, 1.5, 7]}' WHERE id = 1))
    row, *others = run_kql("J | where tolong(j.n[0]) == 5 and tostring(j['é k']) == '😀' | project s = tostring(j['é k']), n = tolong(j.n[-1]), j")
    assert_equal ["😀", 7, []], [row["s"], row["n"], others]
    assert_equal({ "é k" => "😀", "n" => [5, 1.5, 7] }, JSON.parse(row["j"]))
  end

  def check_results
    row = run_kql("T | where id == 1 | extend day = bin(ts, 1d)").first
    assert_equal [1, "a", 0.1], row.values_at("id", "name", "v")
    assert_equal @db.dialect == "postgres" ? true : 1, row["ok"]
    ts, day = row.values_at("ts", "day")
    # SQLite has no datetime type.
    if @db.dialect == "sqlite"
      assert_equal "2024-01-01T10:00:00.123456Z", ts
      ts, day = [ts, day].map { |text| Time.iso8601(text) }
    end
    assert_equal Time.utc(2024, 1, 1, 10, 0, 0, 123_456), ts
    assert_equal Time.utc(2024, 1, 1), day
    assert_equal [nil, nil, nil], run_kql("T | where id == #{LARGE}").first.values_at("ts", "v", "ok")
    assert_equal ["é😀"], run_kql("T | where id == 2").map { |r| r["name"] }
  end
end
