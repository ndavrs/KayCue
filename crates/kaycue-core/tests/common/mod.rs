use kaycue::{AccessPolicy, Column, RowFilter, ScalarType, Schema, Storage, Table, TimeUnit};

pub fn schema() -> Schema {
    Schema::new([
        Table::new("Events")
            .source(["app", "events"])
            .column("tenant", ScalarType::Long)
            .column("id", ScalarType::Long)
            .column("name", ScalarType::String)
            .column("ts", ScalarType::DateTime)
            .column("v", ScalarType::Real)
            .column("ok", ScalarType::Bool),
        Table::new("Calls")
            .source(["app", "calls"])
            .column("id", ScalarType::Long)
            .add(Column::new("ts", ScalarType::DateTime).stored_as(Storage::Integer(TimeUnit::Milliseconds)))
            .add(Column::new("started", ScalarType::DateTime).stored_as(Storage::Integer(TimeUnit::Seconds)))
            .add(Column::new("d", ScalarType::Timespan).stored_as(Storage::Integer(TimeUnit::Milliseconds)))
            .add(Column::new("us", ScalarType::Timespan).stored_as(Storage::Integer(TimeUnit::Microseconds))),
        Table::new("Renamed")
            .column("id", ScalarType::Long)
            .add(Column::new("count", ScalarType::Long).source("n \"1\""))
            .add(
                Column::new("duration", ScalarType::Timespan)
                    .stored_as(Storage::Integer(TimeUnit::Milliseconds))
                    .source("duration_ms"),
            ),
        Table::new("Docs").source(["app", "docs"]).column("id", ScalarType::Long).column("input", ScalarType::Dynamic),
        Table::new("Runs")
            .source(["app", "runs"])
            .column("id", ScalarType::Long)
            .column("name", ScalarType::String)
            .add(Column::new("failed", ScalarType::Bool).stored_as(Storage::Text))
            .add(Column::new("live", ScalarType::Bool).stored_as(Storage::Text).source("is_live"))
            .key("id"),
        Table::new("Secrets").column("key", ScalarType::String),
    ])
    .unwrap()
}

pub fn policy() -> AccessPolicy {
    AccessPolicy::new()
        .allow_rows("Events", RowFilter::equals("tenant", 42))
        .hide_column("Events", "tenant")
        .allow_all_rows("Calls")
        .allow_all_rows("Docs")
        .allow_rows("Renamed", RowFilter::equals("count", 1))
        .allow_rows("Runs", RowFilter::equals("live", true))
}
