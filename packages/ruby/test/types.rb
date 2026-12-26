# frozen_string_literal: true

# `rake test:types` runs this with a check that compares every call with sig/kaycue.rbs.
require "kaycue"

schema = KayCue::Schema.new(tables: { T: { source: "t", columns: { "id" => :long, v: "real", ts: { type: :datetime, unit: :seconds } } } })
user = schema.for_user(tables: { "T" => { where: { id: [1, 2] }, hide: [:id] } }, max_rows: 10)
schema.for_user(tables: { T: { all_rows: true } })
schema.session_setup(:postgres)
raise "Unexpected parameters" unless user.compile("T | where v > 1.5", :mysql).params == [1, 2, 1.5, 10]

user.compile("T", "postgres").columns.first.type
raise "Expected an error" if user.check("T | where x == 1").first.span.size != 1

user.complete("T | where v", 11).items.first.insert_text
user.hover("T | where v", 11).title
user.hover("T |  ", 5)

begin
  schema.session_setup(1)
rescue RBS::Test::Tester::TypeError
  puts "The types match."
else
  raise "The type check is not active."
end
