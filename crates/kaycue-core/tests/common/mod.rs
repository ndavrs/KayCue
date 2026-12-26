use kaycue::{AccessPolicy, RowFilter, ScalarType, Schema, Storage, Table, TimeUnit};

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
            .stored_column("ts", ScalarType::DateTime, Storage::Integer(TimeUnit::Milliseconds))
            .stored_column("started", ScalarType::DateTime, Storage::Integer(TimeUnit::Seconds))
            .stored_column("d", ScalarType::Timespan, Storage::Integer(TimeUnit::Milliseconds))
            .stored_column("us", ScalarType::Timespan, Storage::Integer(TimeUnit::Microseconds)),
        Table::new("Secrets").column("key", ScalarType::String),
    ])
    .unwrap()
}

pub fn policy() -> AccessPolicy {
    AccessPolicy::new()
        .allow_rows("Events", RowFilter::equals("tenant", 42))
        .hide_column("Events", "tenant")
        .allow_all_rows("Calls")
}
