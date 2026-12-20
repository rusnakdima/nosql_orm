pub mod event;
pub mod listener;
pub mod watch;

pub use event::{DeleteEvent, Event, EventType, InsertEvent, QueryEvent, UpdateEvent};
pub use listener::{EntityEventListener, EntityEvents};
pub use watch::{
  watch, watch_polling, ChangeFeed, Watch, WatchConfig, WatchMode, DEFAULT_EVENT_BUFFER,
  DEFAULT_POLL_INTERVAL,
};

#[cfg(test)]
mod tests;
