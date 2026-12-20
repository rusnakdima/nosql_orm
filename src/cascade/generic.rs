use crate::cascade::spec::CascadeSpec;
use crate::error::OrmResult;
use crate::provider::Storage;

impl<P: Storage> crate::CascadeManager<P> {
  /// Deletes every row of each spec's collection whose spec field equals
  /// `entity_id`, and answers how many rows were removed in total.
  ///
  /// Entries run in order. A related collection with no matching rows -
  /// or one that does not exist yet - is not an error: it contributes 0 and
  /// the remaining entries still run (the `Storage` absent-collection
  /// contract). SQL backends cannot tell a missing table from an empty one,
  /// so there `delete_many` surfaces the missing-table error instead.
  ///
  /// The row named by `entity_id` is not touched; callers remove it after
  /// this returns (see `Repository::delete_with_cascade`).
  pub async fn delete_related(&self, entity_id: &str, specs: &[CascadeSpec]) -> OrmResult<usize> {
    let mut deleted = 0;
    for spec in specs {
      deleted += self
        .provider
        .delete_many(&spec.collection, Some(spec.as_filter(entity_id)))
        .await?;
    }
    Ok(deleted)
  }
}
