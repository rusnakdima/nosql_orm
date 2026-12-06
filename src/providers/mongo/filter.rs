use mongodb::bson::{doc, to_bson, Bson, Document};

use crate::error::{OrmError, OrmResult};
use crate::providers::mongo::helpers::regex_escape;
use crate::query::Filter;

const MAX_PATTERN_LENGTH: usize = 500;
const MAX_REPEAT_COUNT: usize = 1000;

fn validate_regex_pattern(pattern: &str) -> OrmResult<()> {
  if pattern.len() > MAX_PATTERN_LENGTH {
    return Err(OrmError::InvalidInput(format!(
      "Regex pattern exceeds maximum length of {}",
      MAX_PATTERN_LENGTH
    )));
  }
  let repeat_count = pattern.matches("{/").count();
  if repeat_count > MAX_REPEAT_COUNT {
    return Err(OrmError::InvalidInput(format!(
      "Regex pattern contains too many repetition quantifiers (max {})",
      MAX_REPEAT_COUNT
    )));
  }
  if pattern.contains("(?")
    || pattern.contains("(?=")
    || pattern.contains("(?!")
    || pattern.contains("(?<=")
    || pattern.contains("(?<!")
  {
    return Err(OrmError::InvalidInput(
      "Regex lookahead/lookbehind assertions not allowed".to_string(),
    ));
  }
  Ok(())
}

// The public field name `id` is stored as BSON `_id`. Reads normalize it back
// and inserts convert it forward, so filters must do the same or a query by id
// silently matches nothing. Only the exact top-level name is translated: a
// dotted path such as `config.id` names a real nested field and stays as-is.
fn filter_field(field: &str) -> &str {
  if field == "id" {
    "_id"
  } else {
    field
  }
}

pub fn filter_to_doc(filter: &Filter) -> OrmResult<Document> {
  match filter {
    Filter::Eq(f, v) => {
      let field = filter_field(f);
      Ok(doc! { field: to_bson(v).unwrap_or(Bson::Null) })
    }
    Filter::Ne(f, v) => {
      let field = filter_field(f);
      Ok(doc! { field: { "$ne": to_bson(v).unwrap_or(Bson::Null) } })
    }
    Filter::Gt(f, v) => {
      let field = filter_field(f);
      Ok(doc! { field: { "$gt": to_bson(v).unwrap_or(Bson::Null) } })
    }
    Filter::Gte(f, v) => {
      let field = filter_field(f);
      Ok(doc! { field: { "$gte": to_bson(v).unwrap_or(Bson::Null) } })
    }
    Filter::Lt(f, v) => {
      let field = filter_field(f);
      Ok(doc! { field: { "$lt": to_bson(v).unwrap_or(Bson::Null) } })
    }
    Filter::Lte(f, v) => {
      let field = filter_field(f);
      Ok(doc! { field: { "$lte": to_bson(v).unwrap_or(Bson::Null) } })
    }
    Filter::In(f, vals) => {
      let field = filter_field(f);
      let bson_vals: Vec<Bson> = vals
        .iter()
        .map(|v| to_bson(v).unwrap_or(Bson::Null))
        .collect();
      Ok(doc! { field: { "$in": bson_vals } })
    }
    Filter::NotIn(f, vals) => {
      let field = filter_field(f);
      let bson_vals: Vec<Bson> = vals
        .iter()
        .map(|v| to_bson(v).unwrap_or(Bson::Null))
        .collect();
      Ok(doc! { field: { "$nin": bson_vals } })
    }
    Filter::ArrayContains(f, v) => {
      let field = filter_field(f);
      Ok(doc! { field: { "$elemMatch": { "$eq": to_bson(v).unwrap_or(Bson::Null) } } })
    }
    Filter::Contains(f, sub) => {
      validate_regex_pattern(sub)?;
      let field = filter_field(f);
      Ok(doc! { field: { "$regex": sub, "$options": "i" } })
    }
    Filter::StartsWith(f, prefix) => {
      let escaped = regex_escape(prefix);
      let field = filter_field(f);
      Ok(doc! { field: { "$regex": format!("^{}", escaped), "$options": "i" } })
    }
    Filter::And(filters) => {
      if filters.is_empty() {
        return Ok(doc! {});
      }
      let mut docs = Vec::new();
      for f in filters {
        docs.push(Bson::Document(filter_to_doc(f)?));
      }
      Ok(doc! { "$and": docs })
    }
    Filter::Or(filters) => {
      if filters.is_empty() {
        return Ok(doc! {});
      }
      let mut docs = Vec::new();
      for f in filters {
        docs.push(Bson::Document(filter_to_doc(f)?));
      }
      Ok(doc! { "$or": docs })
    }
    Filter::Not(inner) => Ok(doc! { "$nor": [filter_to_doc(inner)?] }),
    Filter::IsNull(f) => {
      let field = filter_field(f);
      Ok(doc! { field: { "$exists": false } })
    }
    Filter::IsNotNull(f) => {
      let field = filter_field(f);
      Ok(doc! { field: { "$exists": true, "$ne": Bson::Null } })
    }
    Filter::Like(f, pattern) => {
      validate_regex_pattern(pattern)?;
      let field = filter_field(f);
      Ok(doc! { field: { "$regex": pattern, "$options": "i" } })
    }
    Filter::EndsWith(f, suffix) => {
      let escaped = regex_escape(suffix);
      let field = filter_field(f);
      Ok(doc! { field: { "$regex": format!(".*{}$", escaped), "$options": "i" } })
    }
    Filter::Between(f, min, max) => {
      let field = filter_field(f);
      Ok(
        doc! { field: { "$gte": to_bson(min).unwrap_or(Bson::Null), "$lte": to_bson(max).unwrap_or(Bson::Null) } },
      )
    }
  }
}
