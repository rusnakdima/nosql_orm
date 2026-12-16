// One measurement per collection, a tagged `id` per document, and the
// complete JSON value in a string field `doc`. Both reads and counts use
// LAST(doc) GROUP BY id because a second write appends a point. Filtering,
// sorting and pagination run in memory after deduplication. InfluxDB has
// no unique constraint: insert/update existence checks are not atomic.
mod admin;
mod introspection;
mod line_protocol;
mod provider;
mod response;
mod storage;

pub use provider::InfluxDbProvider;

#[cfg(test)]
mod tests;
