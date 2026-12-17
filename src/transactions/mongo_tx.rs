// Compatibility module: the Mongo write-buffer transaction is the shared
// `WriteBufferStorage` (see `crate::write_buffer`). Kept so the public
// `nosql_orm::mongo_tx::MongoTxStorage` path stays valid.

pub use crate::write_buffer::WriteBufferStorage;

pub type MongoTxStorage<P> = WriteBufferStorage<P>;
