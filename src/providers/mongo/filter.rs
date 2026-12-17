use mongodb::bson::{doc, to_bson, Bson, Document};

use crate::error::OrmResult;
use crate::providers::mongo::helpers::regex_escape;
use crate::query::Filter;

// SQL LIKE (`%` any sequence, `_` one character) as an anchored regex. Every
// other character is escaped, so a filter value never becomes a regex.
fn like_to_regex(pattern: &str) -> String {
  let mut regex = String::from("^");
  for ch in pattern.chars() {
    match ch {
      '%' => regex.push_str(".*"),
      '_' => regex.push('.'),
      other => regex.push_str(&regex_escape(&other.to_string())),
    }
  }
  regex.push('$');
  regex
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
    // Null semantics follow SQL, the cross-backend reference: `{field: null}`
    // matches a missing field or an explicit null, `$ne: null` excludes both.
    Filter::Eq(f, v) if v.is_null() => {
      let field = filter_field(f);
      Ok(doc! { field: Bson::Null })
    }
    Filter::Eq(f, v) => {
      let field = filter_field(f);
      Ok(doc! { field: to_bson(v).unwrap_or(Bson::Null) })
    }
    Filter::Ne(f, v) if v.is_null() => {
      let field = filter_field(f);
      Ok(doc! { field: { "$ne": Bson::Null } })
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
      // Literal, case-insensitive substring - the same meaning as in memory.
      let escaped = regex_escape(sub);
      let field = filter_field(f);
      Ok(doc! { field: { "$regex": escaped, "$options": "i" } })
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
      Ok(doc! { field: Bson::Null })
    }
    Filter::IsNotNull(f) => {
      let field = filter_field(f);
      Ok(doc! { field: { "$ne": Bson::Null } })
    }
    Filter::Like(f, pattern) => {
      let field = filter_field(f);
      Ok(doc! { field: { "$regex": like_to_regex(pattern), "$options": "i" } })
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
