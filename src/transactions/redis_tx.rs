// Compatibility module: the Redis write-buffer transaction is the shared
// `WriteBufferStorage` (see `crate::write_buffer`). Kept so the public
// `nosql_orm::redis_tx::RedisTxStorage` path stays valid.

pub use crate::write_buffer::WriteBufferStorage;

pub type RedisTxStorage<P> = WriteBufferStorage<P>;
