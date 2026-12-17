use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
  Asc,
  Desc,
}

// Keyset pagination position: the last row's value in the sort field (typed,
// so a numeric field continues numerically) plus its id as tiebreaker.
//
// Gap-free pagination needs the sort field to be unique (or to be the id):
// with duplicate sort values the provider's tie order is not known, so the
// id tiebreaker cannot guarantee a total order.
#[derive(Debug, Clone)]
pub struct Cursor {
  pub last_id: String,
  pub sort_field: String,
  pub sort_asc: bool,
  pub last_value: Value,
}

impl Cursor {
  pub fn new(last_id: String, sort_field: String, sort_asc: bool) -> Self {
    let last_value = Value::String(last_id.clone());
    Self {
      last_id,
      sort_field,
      sort_asc,
      last_value,
    }
  }

  pub fn with_last_value(mut self, value: Value) -> Self {
    self.last_value = value;
    self
  }

  pub fn as_filter(&self) -> super::Filter {
    let op = |field: String, value: Value| {
      if self.sort_asc {
        super::Filter::Gt(field, value)
      } else {
        super::Filter::Lt(field, value)
      }
    };
    super::Filter::Or(vec![
      op(self.sort_field.clone(), self.last_value.clone()),
      super::Filter::And(vec![
        super::Filter::Eq(self.sort_field.clone(), self.last_value.clone()),
        op("id".to_string(), Value::String(self.last_id.clone())),
      ]),
    ])
  }
}

impl Default for Cursor {
  fn default() -> Self {
    Self {
      last_id: String::new(),
      sort_field: String::new(),
      sort_asc: true,
      last_value: Value::Null,
    }
  }
}

#[derive(Debug)]
pub struct PaginatedResult<T> {
  pub data: Vec<T>,
  pub next_cursor: Option<Cursor>,
  pub has_more: bool,
}

#[derive(Debug, Clone)]
pub struct OrderBy {
  pub field: String,
  pub direction: SortDirection,
}

impl OrderBy {
  pub fn asc(field: impl Into<String>) -> Self {
    Self {
      field: field.into(),
      direction: SortDirection::Asc,
    }
  }
  pub fn desc(field: impl Into<String>) -> Self {
    Self {
      field: field.into(),
      direction: SortDirection::Desc,
    }
  }
}
