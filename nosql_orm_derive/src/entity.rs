use proc_macro::TokenStream;
use quote::quote;
use syn::{DeriveInput, Meta};

pub fn generate_entity(input: &DeriveInput) -> TokenStream {
  generate_orm_entity(input)
}

pub fn generate_orm_entity(input: &DeriveInput) -> TokenStream {
  let name = &input.ident;
  let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();

  let mut table_name = to_snake_case(&name.to_string());
  let mut id_field = "id".to_string();
  let mut has_soft_delete = false;
  let mut relations: Vec<proc_macro2::TokenStream> = Vec::new();
  let mut indexes: Vec<proc_macro2::TokenStream> = Vec::new();
  let mut sql_columns: Vec<proc_macro2::TokenStream> = Vec::new();
  let mut frontend_excluded_fields: Vec<String> = Vec::new();
  let mut embedded_fields: Vec<String> = Vec::new();
  let mut timestamps = false;
  let has_deleted_at_field = false;
  let _has_created_at_field = false;
  let _has_updated_at_field = false;

  for attr in &input.attrs {
    let meta = &attr.meta;
    match meta {
      Meta::NameValue(nv) => {
        let ident = nv
          .path
          .get_ident()
          .map(|i| i.to_string())
          .unwrap_or_default();
        if ident == "table_name" {
          if let syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
          }) = &nv.value
          {
            table_name = s.value();
          }
        } else if ident == "id_field" {
          if let syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
          }) = &nv.value
          {
            id_field = s.value();
          }
        } else if ident == "index" {
          if let syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
          }) = &nv.value
          {
            let idx = parse_index_attr(&s.value());
            if let Some(i) = idx {
              indexes.push(i);
            }
          }
        } else if ident == "sql_column" {
          if let syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
          }) = &nv.value
          {
            let col = parse_sql_column_attr(&s.value());
            if let Some(c) = col {
              sql_columns.push(c);
            }
          }
        } else if ident == "frontend_exclude" {
          if let syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
          }) = &nv.value
          {
            frontend_excluded_fields.push(s.value());
          }
        } else if ident == "embedded" {
          if let syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
          }) = &nv.value
          {
            for field in s.value().split(',') {
              let field = field.trim().trim_matches('"').trim().to_string();
              if !field.is_empty() {
                embedded_fields.push(field);
              }
            }
          }
        } else if ident == "entity" {
          if let syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
          }) = &nv.value
          {
            table_name = s.value();
          }
        }
      }
      Meta::Path(p) => {
        let ident = p.get_ident().map(|i| i.to_string()).unwrap_or_default();
        if ident == "soft_delete" {
          has_soft_delete = true;
        } else if ident == "timestamp" {
          timestamps = true;
        }
      }
      Meta::List(list) => {
        let ident = list
          .path
          .get_ident()
          .map(|i| i.to_string())
          .unwrap_or_default();
        if ident == "entity" || ident == "table_name" {
          if let Ok(s) = list.parse_args::<syn::LitStr>() {
            table_name = s.value();
          }
        } else if ident == "id_field" {
          let ts_str = list.tokens.to_string();
          let field = ts_str.trim().trim_matches('"').trim().to_string();
          if !field.is_empty() {
            id_field = field;
          }
        } else if ident == "one_to_many"
          || ident == "many_to_one"
          || ident == "one_to_one"
          || ident == "many_to_many"
        {
          let rel = parse_relation_attr(&ident, &list.tokens);
          if let Some(r) = rel {
            relations.push(r);
          }
        } else if ident == "index" {
          let idx = parse_index_list(&list.tokens);
          if let Some(i) = idx {
            indexes.push(i);
          }
        } else if ident == "sql_column" {
          let col = parse_sql_column_list(&list.tokens);
          if let Some(c) = col {
            sql_columns.push(c);
          }
        } else if ident == "frontend_exclude" {
          let ts_str = list.tokens.to_string();
          for field in ts_str.split(',') {
            let field = field.trim().trim_matches('"').trim().to_string();
            if !field.is_empty() {
              frontend_excluded_fields.push(field);
            }
          }
        } else if ident == "embedded" {
          let ts_str = list.tokens.to_string();
          for field in ts_str.split(',') {
            let field = field.trim().trim_matches('"').trim().to_string();
            if !field.is_empty() {
              embedded_fields.push(field);
            }
          }
        } else if ident == "Relations" || ident == "relations" {
          let rels = parse_relations_attr(&list.tokens);
          relations.extend(rels);
        }
      }
    }
  }

  let mut all_outputs: Vec<proc_macro2::TokenStream> = Vec::new();

  let has_soft_delete_attr = has_soft_delete || has_deleted_at_field;
  let timestamps_attr = timestamps;

  let indexes_impl = if indexes.is_empty() {
    quote! { Vec::new() }
  } else {
    quote! { vec![#(#indexes),*] }
  };

  let sql_columns_impl = if sql_columns.is_empty() {
    quote! { Vec::new() }
  } else {
    quote! { vec![#(#sql_columns),*] }
  };

  let relations_impl = if relations.is_empty() {
    quote! { vec![] }
  } else {
    quote! { vec![#(#relations),*] }
  };

  let id_field_ident = syn::Ident::new(&id_field, proc_macro2::Span::call_site());
  let boolean_fields = boolean_fields(input);
  let boolean_fields_impl = if boolean_fields.is_empty() {
    quote! { Vec::new() }
  } else {
    quote! { vec![#(#boolean_fields),*] }
  };
  let embedded_fields_method = if embedded_fields.is_empty() {
    quote! {}
  } else {
    quote! { fn embedded_fields() -> Vec<&'static str> { vec![#(#embedded_fields),*] } }
  };
  let entity_impl = quote! {
      impl #impl_generics ::nosql_orm::Entity for #name #ty_generics #where_clause {
          fn meta() -> ::nosql_orm::EntityMeta {
              ::nosql_orm::EntityMeta::new(#table_name).with_id_field(#id_field)
          }
          fn get_id(&self) -> Option<String> { self.#id_field_ident.clone() }
          fn set_id(&mut self, id: String) { self.#id_field_ident = Some(id); }
          fn is_soft_deletable() -> bool { #has_soft_delete_attr }
          fn indexes() -> Vec<::nosql_orm::nosql_index::NosqlIndex> { #indexes_impl }
          fn sql_columns() -> Vec<::nosql_orm::sql::SqlColumnDef> { #sql_columns_impl }
          fn boolean_fields() -> Vec<&'static str> { #boolean_fields_impl }
          #embedded_fields_method
      }
  };
  all_outputs.push(entity_impl);

  let relations_impl_block = quote! {
      impl #impl_generics ::nosql_orm::relations::WithRelations for #name #ty_generics #where_clause {
          fn relations() -> Vec<::nosql_orm::relations::RelationDef> {
              #relations_impl
          }
      }
  };
  all_outputs.push(relations_impl_block);

  if has_soft_delete_attr {
    let soft_delete_impl = quote! {
        impl #impl_generics ::nosql_orm::SoftDeletable for #name #ty_generics #where_clause {
            fn deleted_at(&self) -> Option<::chrono::DateTime<::chrono::Utc>> {
                self.deleted_at
            }
            fn set_deleted_at(&mut self, d: Option<::chrono::DateTime<::chrono::Utc>>) {
                self.deleted_at = d;
            }
        }
    };
    all_outputs.push(soft_delete_impl);
  }

  if timestamps_attr {
    let timestamps_impl = quote! {
        impl #impl_generics ::nosql_orm::Timestamps for #name #ty_generics #where_clause {
            fn created_at(&self) -> Option<::chrono::DateTime<::chrono::Utc>> {
                self.created_at
            }
            fn updated_at(&self) -> Option<::chrono::DateTime<::chrono::Utc>> {
                self.updated_at
            }
            fn set_created_at(&mut self, d: ::chrono::DateTime<::chrono::Utc>) {
                self.created_at = Some(d);
            }
            fn set_updated_at(&mut self, d: ::chrono::DateTime<::chrono::Utc>) {
                self.updated_at = Some(d);
            }
            fn apply_timestamps_for_insert(&mut self) {
                let now = ::chrono::Utc::now();
                if self.created_at.is_none() {
                    self.created_at = Some(now);
                }
                if self.updated_at.is_none() {
                    self.updated_at = Some(now);
                }
            }
            fn apply_timestamps_for_update(&mut self) {
                self.updated_at = Some(::chrono::Utc::now());
            }
        }
    };
    all_outputs.push(timestamps_impl);
  }

  let frontend_impl = if !frontend_excluded_fields.is_empty() {
    let fields: Vec<&str> = frontend_excluded_fields
      .iter()
      .map(|s| s.as_str())
      .collect();
    Some(quote! {
        impl #impl_generics ::nosql_orm::FrontendProjection for #name #ty_generics #where_clause {
            fn frontend_excluded_fields() -> Vec<&'static str> {
                vec![#(#fields),*]
            }
        }
    })
  } else {
    None
  };

  if let Some(front_impl) = frontend_impl {
    all_outputs.push(front_impl);
  }

  quote! { #(#all_outputs)* }.into()
}

pub fn generate_model(input: &DeriveInput) -> TokenStream {
  generate_entity(input)
}

pub fn generate_orm_entity_macro(input: &DeriveInput) -> TokenStream {
  generate_orm_entity(input)
}

fn parse_relations_attr(tokens: &proc_macro2::TokenStream) -> Vec<proc_macro2::TokenStream> {
  let ts_str = tokens.to_string();
  let rels: Vec<&str> = ts_str
    .split(',')
    .map(|s| s.trim().trim_matches('"').trim())
    .filter(|s| !s.is_empty())
    .collect();

  rels
    .iter()
    .map(|rel_name| {
      let collection = to_snake_case(rel_name);
      let key = format!("{}_id", rel_name.to_lowercase());
      quote! {
          ::nosql_orm::relations::RelationDef::one_to_many(#rel_name, #collection, #key)
      }
    })
    .collect()
}

fn parse_relation_attr(
  rel_type: &str,
  tokens: &proc_macro2::TokenStream,
) -> Option<proc_macro2::TokenStream> {
  let ts_str = tokens.to_string();
  let parts: Vec<&str> = ts_str
    .split(',')
    .map(|s| s.trim().trim_matches('"'))
    .collect();

  let name = parts.first()?;
  let target = parts.get(1).copied().unwrap_or("");
  let key = parts.get(2).copied().unwrap_or("id");

  let on_delete_str = parts.get(3).copied().unwrap_or("");
  let is_cascade = on_delete_str.contains("Cascade");
  let on_delete = if is_cascade {
    quote! { ::nosql_orm::sql::types::SqlOnDelete::Cascade }
  } else if on_delete_str.contains("Null") {
    quote! { ::nosql_orm::sql::types::SqlOnDelete::SetNull }
  } else if on_delete_str.contains("Restrict") {
    quote! { ::nosql_orm::sql::types::SqlOnDelete::Restrict }
  } else {
    quote! { ::nosql_orm::sql::types::SqlOnDelete::NoAction }
  };

  match rel_type {
    "one_to_many" => {
      let mut rel = quote! {
          ::nosql_orm::relations::RelationDef::one_to_many(#name, #target, #key).on_delete(#on_delete).cascade_hard_delete(#is_cascade).cascade_soft_delete(#is_cascade)
      };
      if let Some(cascade_soft) = parse_cascade_attr(&ts_str, "cascade_soft_delete") {
        rel = quote! { #rel.cascade_soft_delete(#cascade_soft) };
      }
      if let Some(cascade_hard) = parse_cascade_attr(&ts_str, "cascade_hard_delete") {
        rel = quote! { #rel.cascade_hard_delete(#cascade_hard) };
      }
      Some(rel)
    }
    "many_to_one" => Some(quote! {
        ::nosql_orm::relations::RelationDef::many_to_one(#name, #target, #key)
    }),
    "one_to_one" => Some(quote! {
        ::nosql_orm::relations::RelationDef::one_to_one(#name, #target, #key)
    }),
    "many_to_many" => Some(quote! {
        ::nosql_orm::relations::RelationDef::many_to_many(#name, #target, #key).on_delete(#on_delete).cascade_hard_delete(#is_cascade).cascade_soft_delete(#is_cascade)
    }),
    _ => None,
  }
}

fn to_snake_case(s: &str) -> String {
  let mut result = String::new();
  for (i, c) in s.chars().enumerate() {
    if c.is_uppercase() && i > 0 {
      result.push('_');
    }
    result.push(c.to_lowercase().next().unwrap_or(c));
  }
  result
}

fn parse_index_attr(s: &str) -> Option<proc_macro2::TokenStream> {
  let parts: Vec<&str> = s.split(',').map(|p| p.trim().trim_matches('"')).collect();
  let field = parts.first()?.trim();
  let order: i32 = parts.get(1).and_then(|o| o.parse().ok()).unwrap_or(1);
  let unique = parts.get(2).map(|u| *u == "unique").unwrap_or(false);

  if unique {
    Some(quote! { ::nosql_orm::nosql_index::NosqlIndex::single(#field, #order).unique(true) })
  } else {
    Some(quote! { ::nosql_orm::nosql_index::NosqlIndex::single(#field, #order) })
  }
}

fn parse_index_list(tokens: &proc_macro2::TokenStream) -> Option<proc_macro2::TokenStream> {
  let ts_str = tokens.to_string();
  parse_index_attr(&ts_str)
}

// `#[sql_column("name", "type", "size"?, "unique"|"primary"?)]`.
//
// Size and modifier are position-independent after the type: the first
// numeric part is the size (only meaningful for varchar/char), and a
// `unique`/`primary` part sets the flag. This keeps the older
// `("name", "type", "unique")` form working while the documented
// `("name", "varchar", "255")` form no longer silently drops the size.
fn parse_sql_column_attr(s: &str) -> Option<proc_macro2::TokenStream> {
  let parts: Vec<&str> = s.split(',').map(|p| p.trim().trim_matches('"')).collect();
  let name = parts.first()?.trim();
  let col_type = parts.get(1).map(|t| t.trim()).unwrap_or("text");

  let mut size: Option<u32> = None;
  let mut is_unique = false;
  let mut is_primary = false;
  for part in parts.iter().skip(2) {
    match *part {
      "unique" => is_unique = true,
      "primary" => is_primary = true,
      other => {
        if let Ok(parsed) = other.parse::<u32>() {
          size = Some(parsed);
        }
      }
    }
  }

  let sql_col_type = match col_type {
    "serial" => quote! { ::nosql_orm::sql::SqlColumnType::Serial },
    "bigserial" => quote! { ::nosql_orm::sql::SqlColumnType::BigSerial },
    "boolean" => quote! { ::nosql_orm::sql::SqlColumnType::Boolean },
    "integer" => quote! { ::nosql_orm::sql::SqlColumnType::Integer },
    "bigint" => quote! { ::nosql_orm::sql::SqlColumnType::BigInt },
    "smallint" => quote! { ::nosql_orm::sql::SqlColumnType::SmallInt },
    "float" => quote! { ::nosql_orm::sql::SqlColumnType::Float },
    "double" => quote! { ::nosql_orm::sql::SqlColumnType::Double },
    "varchar" => {
      let size: u32 = size.unwrap_or(255);
      quote! { ::nosql_orm::sql::SqlColumnType::VarChar(#size) }
    }
    "char" => {
      let size: u32 = size.unwrap_or(1);
      quote! { ::nosql_orm::sql::SqlColumnType::Char(#size) }
    }
    "text" => quote! { ::nosql_orm::sql::SqlColumnType::Text },
    "date" => quote! { ::nosql_orm::sql::SqlColumnType::Date },
    "time" => quote! { ::nosql_orm::sql::SqlColumnType::Time },
    "datetime" => quote! { ::nosql_orm::sql::SqlColumnType::DateTime },
    "timestamp" => quote! { ::nosql_orm::sql::SqlColumnType::Timestamp },
    "json" => quote! { ::nosql_orm::sql::SqlColumnType::Json },
    "jsonb" => quote! { ::nosql_orm::sql::SqlColumnType::JsonB },
    "uuid" => quote! { ::nosql_orm::sql::SqlColumnType::Uuid },
    _ => quote! { ::nosql_orm::sql::SqlColumnType::Text },
  };

  let mut col = quote! { ::nosql_orm::sql::SqlColumnDef::new(#name, #sql_col_type) };
  if is_primary {
    col = quote! { #col.primary_key() };
  } else if is_unique {
    col = quote! { #col.unique() };
  }
  Some(col)
}

fn parse_sql_column_list(tokens: &proc_macro2::TokenStream) -> Option<proc_macro2::TokenStream> {
  let ts_str = tokens.to_string();
  parse_sql_column_attr(&ts_str)
}

fn parse_cascade_attr(ts_str: &str, attr_name: &str) -> Option<bool> {
  if ts_str.contains(attr_name) {
    Some(
      ts_str.contains(&format!("{}(true)", attr_name))
        || ts_str.contains(&format!("{} = true", attr_name)),
    )
  } else {
    None
  }
}

/// The fields that hold a boolean.
///
/// A SQL database has no boolean type: a boolean column is an integer that
/// holds 0 or 1. The entity says which of its fields are booleans, so the
/// integers can be read back as the booleans they stand for. The field
/// types say which fields those are.
fn boolean_fields(input: &DeriveInput) -> Vec<String> {
  let rename_all = serde_rename_all(input);
  let syn::Data::Struct(data) = &input.data else {
    return Vec::new();
  };
  let syn::Fields::Named(fields) = &data.fields else {
    return Vec::new();
  };

  let mut names = Vec::new();
  for field in &fields.named {
    if !holds_a_boolean(&field.ty) {
      continue;
    }
    let Some(ident) = &field.ident else {
      continue;
    };
    let name = serde_field_name(&ident.to_string(), &field.attrs, &rename_all);
    names.push(name);
  }
  names
}

/// Whether a field's type is a boolean, or an optional boolean.
fn holds_a_boolean(ty: &syn::Type) -> bool {
  let syn::Type::Path(path) = ty else {
    return false;
  };
  let Some(segment) = path.path.segments.last() else {
    return false;
  };
  if segment.ident == "bool" {
    return true;
  }
  if segment.ident != "Option" {
    return false;
  }
  let syn::PathArguments::AngleBracketed(arguments) = &segment.arguments else {
    return false;
  };
  arguments.args.iter().any(|argument| {
    let syn::GenericArgument::Type(inner) = argument else {
      return false;
    };
    let syn::Type::Path(inner_path) = inner else {
      return false;
    };
    inner_path
      .path
      .segments
      .last()
      .map(|segment| segment.ident == "bool")
      .unwrap_or(false)
  })
}

/// The rule the container gives the field names in the store.
fn serde_rename_all(input: &DeriveInput) -> Option<String> {
  for attr in &input.attrs {
    if !attr.path().is_ident("serde") {
      continue;
    }
    let mut rename_all = None;
    let _ = attr.parse_nested_meta(|meta| {
      if meta.path.is_ident("rename_all") {
        let value: syn::LitStr = meta.value()?.parse()?;
        rename_all = Some(value.value());
      }
      Ok(())
    });
    if rename_all.is_some() {
      return rename_all;
    }
  }
  None
}

/// The name a field has in the store.
fn serde_field_name(field: &str, attrs: &[syn::Attribute], rename_all: &Option<String>) -> String {
  for attr in attrs {
    if !attr.path().is_ident("serde") {
      continue;
    }
    let mut rename = None;
    let _ = attr.parse_nested_meta(|meta| {
      if meta.path.is_ident("rename") {
        let value: syn::LitStr = meta.value()?.parse()?;
        rename = Some(value.value());
      }
      Ok(())
    });
    if let Some(rename) = rename {
      return rename;
    }
  }

  match rename_all.as_deref() {
    Some("camelCase") => to_camel_case(field),
    Some("PascalCase") => {
      let camel = to_camel_case(field);
      let mut chars = camel.chars();
      match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => camel,
      }
    }
    Some("snake_case") => to_snake_case(field),
    Some("SCREAMING_SNAKE_CASE") => to_snake_case(field).to_uppercase(),
    Some("kebab-case") => to_snake_case(field).replace('_', "-"),
    Some("SCREAMING-KEBAB-CASE") => to_snake_case(field).to_uppercase().replace('_', "-"),
    Some("lowercase") => field.to_lowercase(),
    Some("UPPERCASE") => field.to_uppercase(),
    _ => field.to_string(),
  }
}

/// `is_active` becomes `isActive`.
fn to_camel_case(s: &str) -> String {
  let mut result = String::new();
  let mut upper_next = false;
  for (i, c) in s.chars().enumerate() {
    if c == '_' {
      upper_next = true;
      continue;
    }
    if i == 0 {
      result.push(c.to_lowercase().next().unwrap_or(c));
      continue;
    }
    if upper_next {
      result.push(c.to_uppercase().next().unwrap_or(c));
      upper_next = false;
      continue;
    }
    result.push(c);
  }
  result
}
